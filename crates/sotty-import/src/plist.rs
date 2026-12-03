//! 最小的 XML plist 解析，只够读 `.itermcolors`。没用 plist crate：它会给 `sotty` 命令带进 time、
//! quick-xml、indexmap、base64 等 12 个 crate，而 `.itermcolors` 只用到 dict、key、real、
//! integer、string 几种标签（sotty-shell.md §9.3）。
//!
//! 输入当不可信数据：
//! - 不处理 DTD：`<!DOCTYPE …>` 整个跳过，带内部子集（`[`）的直接拒绝；
//! - 只认 XML 预定义的 5 个实体和数字字符引用，别的实体报错，不做任何展开；
//! - 嵌套最多 [`MAX_DEPTH`] 层，元素最多 [`MAX_ELEMENTS`] 个。

/// plist 的值。`data`、`date` 这类用不上的标签读成 [`Value::Other`]。
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Dict(Vec<(String, Value)>),
    Array(Vec<Value>),
    String(String),
    Real(f64),
    Integer(i64),
    Bool(bool),
    Other,
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Dict(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Real(v) => Some(*v),
            Value::Integer(v) => Some(*v as f64),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }
}

const MAX_DEPTH: usize = 16;
const MAX_ELEMENTS: usize = 20_000;

/// 解析整个文档，返回 `<plist>` 里的那个值。错误是一句英文说明。
pub fn parse(text: &str) -> Result<Value, String> {
    let mut p = Parser {
        s: text,
        pos: 0,
        elements: 0,
    };
    p.prolog()?;
    let (name, empty) = p.open_tag()?;
    if name != "plist" {
        return Err(format!("expected <plist>, found <{}>", clip(name)));
    }
    if empty {
        return Err("empty <plist>".into());
    }
    let value = p.value(1)?;
    p.close_tag("plist")?;
    p.misc()?;
    if p.pos != p.s.len() {
        return Err("unexpected content after </plist>".into());
    }
    Ok(value)
}

struct Parser<'a> {
    s: &'a str,
    pos: usize,
    elements: usize,
}

fn clip(s: &str) -> String {
    crate::report::clean(s, 30)
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.s[self.pos..]
    }

    fn skip_ws(&mut self) {
        let r = self.rest();
        self.pos += r.len() - r.trim_start().len();
    }

    /// 跳过到 `end`（包含）。
    fn skip_past(&mut self, end: &str, what: &str) -> Result<(), String> {
        match self.rest().find(end) {
            Some(i) => {
                self.pos += i + end.len();
                Ok(())
            }
            None => Err(format!("unterminated {what}")),
        }
    }

    /// 空白、注释、处理指令。
    fn misc(&mut self) -> Result<(), String> {
        loop {
            self.skip_ws();
            if self.rest().starts_with("<!--") {
                self.skip_past("-->", "comment")?;
            } else if self.rest().starts_with("<?") {
                self.skip_past("?>", "processing instruction")?;
            } else {
                return Ok(());
            }
        }
    }

    fn prolog(&mut self) -> Result<(), String> {
        // UTF-8 BOM
        if self.rest().starts_with('\u{feff}') {
            self.pos += '\u{feff}'.len_utf8();
        }
        self.misc()?;
        if self.rest().starts_with("<!DOCTYPE") {
            let end = self
                .rest()
                .find('>')
                .ok_or_else(|| "unterminated DOCTYPE".to_owned())?;
            if self.rest()[..end].contains('[') {
                return Err("DOCTYPE with an internal subset is not supported".into());
            }
            self.pos += end + 1;
        }
        self.misc()
    }

    /// `<name attr="…">` 或 `<name/>`。返回（名字，是否自闭合）。属性忽略。
    fn open_tag(&mut self) -> Result<(&'a str, bool), String> {
        self.misc()?;
        let r = self.rest();
        if !r.starts_with('<') || r.starts_with("</") {
            return Err("expected an element".into());
        }
        let end = r.find('>').ok_or_else(|| "unterminated tag".to_owned())?;
        let inner = &r[1..end];
        let (inner, empty) = match inner.strip_suffix('/') {
            Some(i) => (i, true),
            None => (inner, false),
        };
        let name = inner.split_ascii_whitespace().next().unwrap_or("");
        if name.is_empty() {
            return Err("empty tag name".into());
        }
        self.elements += 1;
        if self.elements > MAX_ELEMENTS {
            return Err("too many elements".into());
        }
        self.pos += end + 1;
        Ok((name, empty))
    }

    fn close_tag(&mut self, name: &str) -> Result<(), String> {
        self.misc()?;
        let r = self.rest();
        let Some(inner) = r.strip_prefix("</") else {
            return Err(format!("expected </{name}>"));
        };
        let end = inner
            .find('>')
            .ok_or_else(|| "unterminated tag".to_owned())?;
        if inner[..end].trim_end() != name {
            return Err(format!(
                "expected </{name}>, found </{}>",
                clip(&inner[..end])
            ));
        }
        self.pos += 2 + end + 1;
        Ok(())
    }

    /// 元素里的文字，到 `</name>` 为止，解码实体。不允许子元素。
    fn text(&mut self, name: &str) -> Result<String, String> {
        let r = self.rest();
        let end = r
            .find('<')
            .ok_or_else(|| format!("unterminated <{name}>"))?;
        let out = decode(&r[..end])?;
        self.pos += end;
        self.close_tag(name)?;
        Ok(out)
    }

    fn value(&mut self, depth: usize) -> Result<Value, String> {
        if depth > MAX_DEPTH {
            return Err("nested too deeply".into());
        }
        let (name, empty) = self.open_tag()?;
        if empty {
            return Ok(match name {
                "dict" => Value::Dict(Vec::new()),
                "array" => Value::Array(Vec::new()),
                "string" => Value::String(String::new()),
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                "data" | "date" => Value::Other,
                other => return Err(format!("unexpected <{}/>", clip(other))),
            });
        }
        Ok(match name {
            "dict" => {
                let mut entries = Vec::new();
                loop {
                    self.misc()?;
                    if self.rest().starts_with("</") {
                        self.close_tag("dict")?;
                        break;
                    }
                    let (k, k_empty) = self.open_tag()?;
                    if k != "key" {
                        return Err(format!("expected <key> in <dict>, found <{}>", clip(k)));
                    }
                    let key = if k_empty {
                        String::new()
                    } else {
                        self.text("key")?
                    };
                    let v = self.value(depth + 1)?;
                    entries.push((key, v));
                }
                Value::Dict(entries)
            }
            "array" => {
                let mut items = Vec::new();
                loop {
                    self.misc()?;
                    if self.rest().starts_with("</") {
                        self.close_tag("array")?;
                        break;
                    }
                    items.push(self.value(depth + 1)?);
                }
                Value::Array(items)
            }
            "string" => Value::String(self.text("string")?),
            "real" => {
                let t = self.text("real")?;
                match t.trim().parse::<f64>() {
                    Ok(v) if v.is_finite() => Value::Real(v),
                    _ => return Err(format!("<real> is not a number: {}", clip(&t))),
                }
            }
            "integer" => {
                let t = self.text("integer")?;
                Value::Integer(
                    t.trim()
                        .parse()
                        .map_err(|_| format!("<integer> is not a number: {}", clip(&t)))?,
                )
            }
            "data" | "date" => {
                self.text(name)?;
                Value::Other
            }
            other => return Err(format!("unexpected <{}>", clip(other))),
        })
    }
}

/// 解码 XML 实体：预定义的 5 个和 `&#NN;`、`&#xNN;`。
fn decode(s: &str) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let end = after
            .find(';')
            .filter(|&e| e <= 10)
            .ok_or_else(|| "unterminated entity".to_owned())?;
        let name = &after[..end];
        let c = match name {
            "lt" => '<',
            "gt" => '>',
            "amp" => '&',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let code = if let Some(hex) = name.strip_prefix("#x") {
                    u32::from_str_radix(hex, 16).ok()
                } else if let Some(dec) = name.strip_prefix('#') {
                    dec.parse().ok()
                } else {
                    None
                };
                code.and_then(char::from_u32)
                    .ok_or_else(|| format!("unknown entity &{};", clip(name)))?
            }
        };
        out.push(c);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_apple_style_document() {
        let doc = "\u{feff}<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
            <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
            <plist version=\"1.0\">\n<dict>\n\
            <!-- a comment -->\n\
            <key>A &amp; B</key><dict><key>Red Component</key><real>0.5</real>\
            <key>N</key><integer>-3</integer><key>S</key><string>P3 &#x41;&#66;&lt;</string>\
            <key>E</key><string/><key>T</key><true/></dict>\n\
            <key>L</key><array><real>1e-1</real><data>AAAA</data></array>\n\
            </dict>\n</plist>\n";
        let v = parse(doc).unwrap();
        let inner = v.get("A & B").unwrap();
        assert_eq!(inner.get("Red Component").unwrap().as_f64(), Some(0.5));
        assert_eq!(inner.get("N").unwrap().as_f64(), Some(-3.0));
        assert_eq!(inner.get("S").unwrap().as_str(), Some("P3 AB<"));
        assert_eq!(inner.get("E").unwrap().as_str(), Some(""));
        assert_eq!(inner.get("T"), Some(&Value::Bool(true)));
        assert_eq!(
            v.get("L"),
            Some(&Value::Array(vec![Value::Real(0.1), Value::Other]))
        );
    }

    #[test]
    fn rejects_what_it_does_not_handle() {
        let wrap = |body: &str| format!("<plist version=\"1.0\">{body}</plist>");
        for (doc, why) in [
            (
                "<!DOCTYPE plist [<!ENTITY a \"aaaa\">]><plist><dict/></plist>".to_owned(),
                "internal subset",
            ),
            (
                wrap("<dict><key>a</key><string>&a;</string></dict>"),
                "unknown entity",
            ),
            (wrap("<dict><string>x</string></dict>"), "expected <key>"),
            (
                wrap("<dict><key>a</key><real>nan</real></dict>"),
                "not a number",
            ),
            (wrap("<dict><key>a</key><real>1</real>"), "expected"),
            (wrap("<foo/>"), "unexpected"),
            ("<plist><dict/></plist><x/>".to_owned(), "after </plist>"),
            ("<dict/>".to_owned(), "expected <plist>"),
            (
                format!("{}{}", "<plist>", "<array>".repeat(40)),
                "nested too deeply",
            ),
        ] {
            let e = parse(&doc).unwrap_err();
            assert!(e.contains(why), "{doc}: {e}");
        }
    }
}
