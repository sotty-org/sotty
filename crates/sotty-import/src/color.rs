//! 颜色的几种写法：`#rgb`、`#rrggbb`、`#rrggbbaa`、`rgb(r, g, b)`、`rgba(r, g, b, a)`，以及表示
//! "不画" 的 `none`、`transparent`。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

/// 解析结果：`Ok(None)` 是 `none` 或 `transparent`。
pub fn parse(s: &str) -> Result<Option<Color>, ()> {
    let s = s.trim().to_ascii_lowercase();
    if s == "none" || s == "transparent" {
        return Ok(None);
    }
    if let Some(hex) = s.strip_prefix('#') {
        return hex_color(hex).map(Some);
    }
    let (args, alpha) = if let Some(rest) = s.strip_prefix("rgba(") {
        (rest, true)
    } else if let Some(rest) = s.strip_prefix("rgb(") {
        (rest, false)
    } else {
        return Err(());
    };
    let args = args.strip_suffix(')').ok_or(())?;
    let parts: Vec<&str> = args.split(',').map(str::trim).collect();
    if parts.len() != if alpha { 4 } else { 3 } {
        return Err(());
    }
    let channel = |p: &str| -> Result<u8, ()> {
        let v: f64 = p.parse().map_err(|_| ())?;
        if (0.0..=255.0).contains(&v) {
            Ok(v.round() as u8)
        } else {
            Err(())
        }
    };
    let a = if alpha {
        let v: f64 = parts[3].parse().map_err(|_| ())?;
        if !(0.0..=1.0).contains(&v) {
            return Err(());
        }
        (v * 255.0).round() as u8
    } else {
        255
    };
    Ok(Some(Color {
        r: channel(parts[0])?,
        g: channel(parts[1])?,
        b: channel(parts[2])?,
        a,
    }))
}

fn hex_color(hex: &str) -> Result<Color, ()> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(());
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| ());
    let nib = |i: usize| {
        u8::from_str_radix(&hex[i..i + 1], 16)
            .map(|v| v * 17)
            .map_err(|_| ())
    };
    Ok(match hex.len() {
        3 => Color {
            r: nib(0)?,
            g: nib(1)?,
            b: nib(2)?,
            a: 255,
        },
        6 => Color {
            r: byte(0)?,
            g: byte(2)?,
            b: byte(4)?,
            a: 255,
        },
        8 => Color {
            r: byte(0)?,
            g: byte(2)?,
            b: byte(4)?,
            a: byte(6)?,
        },
        _ => return Err(()),
    })
}

impl Color {
    pub fn opaque(&self) -> bool {
        self.a == 255
    }

    /// `#rrggbb`，带透明度时 `#rrggbbaa`。
    pub fn hex(&self) -> String {
        if self.opaque() {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
        }
    }

    /// 叠在不透明的 `bg` 上的结果（按 sRGB 数值直接混合，和浏览器一样）。
    pub fn over(&self, bg: Color) -> Color {
        let a = f64::from(self.a) / 255.0;
        let mix = |f: u8, b: u8| (f64::from(f) * a + f64::from(b) * (1.0 - a)).round() as u8;
        Color {
            r: mix(self.r, bg.r),
            g: mix(self.g, bg.g),
            b: mix(self.b, bg.b),
            a: 255,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(s: &str) -> String {
        parse(s).unwrap().unwrap().hex()
    }

    #[test]
    fn spellings() {
        assert_eq!(c("#1E1E2E"), "#1e1e2e");
        assert_eq!(c("#abc"), "#aabbcc");
        assert_eq!(c("#11223380"), "#11223380");
        assert_eq!(c("rgb(255, 0, 16)"), "#ff0010");
        assert_eq!(c("rgba(255,255,255,0.06)"), "#ffffff0f");
        assert_eq!(c("RGBA(0, 0, 0, 1)"), "#000000");
        assert_eq!(parse("none"), Ok(None));
        assert_eq!(parse("transparent"), Ok(None));
        for bad in [
            "",
            "#12",
            "#12345g",
            "red",
            "rgba(1,2,3)",
            "rgb(256,0,0)",
            "rgba(0,0,0,2)",
            "#ééé",
        ] {
            assert_eq!(parse(bad), Err(()), "{bad}");
        }
    }

    #[test]
    fn blending() {
        let bg = parse("#000000").unwrap().unwrap();
        let fg = parse("rgba(255,255,255,0.5)").unwrap().unwrap();
        assert_eq!(fg.over(bg).hex(), "#808080");
    }
}
