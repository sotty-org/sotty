//! kitty graphics 的控制数据：`G<key>=<value>,<key>=<value>...;<payload>`。

/// 解析好的一条命令。字段名对应协议里的单字母 key，缺省值按规范。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Command {
    /// a：t 传输（缺省）、T 传输并显示、p 显示、d 删除、q 查询，以及动画相关的 f/a/c。
    pub(crate) action: u8,
    /// q：1 不报成功，2 成功失败都不报。
    pub(crate) quiet: u8,
    /// f：24 RGB、32 RGBA（缺省）、100 PNG。
    pub(crate) format: u32,
    /// t：d 直接（缺省）、f 文件、t 临时文件、s 共享内存。
    pub(crate) medium: u8,
    /// s、v：像素宽高（RGB/RGBA 必须给）。
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// i、I、p：图片 id、图片号、摆放 id。
    pub(crate) image_id: u32,
    pub(crate) image_number: u32,
    pub(crate) placement_id: u32,
    /// o=z：zlib 压缩。
    pub(crate) zlib: bool,
    /// m=1：后面还有分块。
    pub(crate) more: bool,
    /// x、y、w、h：取图片的哪一块（像素）。
    pub(crate) src: (u32, u32, u32, u32),
    /// X、Y：左上角在格子里的像素偏移。
    pub(crate) offset: (u32, u32),
    /// c、r：占多少列、多少行。
    pub(crate) cols: u32,
    pub(crate) rows: u32,
    /// C=1：显示后光标不动。
    pub(crate) no_cursor_move: bool,
    /// U=1：虚拟摆放（给 Unicode placeholder 用）。
    pub(crate) virtual_placement: bool,
    pub(crate) z: i32,
    /// P、Q：相对摆放的父图片和父摆放（不支持，收到就报错）。
    pub(crate) parent: (u32, u32),
    /// d：删除哪些（缺省 a）。
    pub(crate) delete: u8,
    /// 删除时用的 x、y（1 起）和范围；和 src 共用同一组 key，这里原样再存一份方便取用。
    pub(crate) raw_xy: (u32, u32),
    /// base64 文本（分块时是这一块）。
    pub(crate) payload: Vec<u8>,
    /// 出现过的 key（按字母，'A'..'z'），用来判断是不是分块传输的后续块。
    keys: u64,
}

impl Command {
    /// 是不是一次新传输的开头：分块传输的后续块只带 m，最多再带 q、i、I。
    pub(crate) fn is_chunk_start(&self) -> bool {
        let allowed = b"mqiI".iter().fold(0u64, |acc, &k| acc | 1 << (k - b'A'));
        self.keys & !allowed != 0 || self.keys & (1 << (b'm' - b'A')) == 0
    }

    /// 解析 APC 的内容（已经去掉开头的 `G`）。格式不对返回 `EINVAL` 的说明。
    pub(crate) fn parse(body: &[u8]) -> Result<Command, &'static str> {
        let (control, payload) = match body.iter().position(|&b| b == b';') {
            Some(i) => (&body[..i], &body[i + 1..]),
            None => (body, &[][..]),
        };
        let mut c = Command {
            action: b't',
            format: 32,
            medium: b'd',
            delete: b'a',
            ..Command::default()
        };
        c.payload = payload.to_vec();
        for kv in control.split(|&b| b == b',').filter(|kv| !kv.is_empty()) {
            let [key, b'=', value @ ..] = kv else {
                return Err("malformed control data");
            };
            let num = || -> Result<u32, &'static str> {
                std::str::from_utf8(value)
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .ok_or("invalid number")
            };
            let ch = || -> Result<u8, &'static str> {
                match value {
                    [b] => Ok(*b),
                    _ => Err("invalid character value"),
                }
            };
            if key.is_ascii_alphabetic() {
                c.keys |= 1 << (key - b'A');
            }
            match key {
                b'a' => c.action = ch()?,
                b'q' => c.quiet = num()?.min(2) as u8,
                b'f' => c.format = num()?,
                b't' => c.medium = ch()?,
                b's' => c.width = num()?,
                b'v' => c.height = num()?,
                b'i' => c.image_id = num()?,
                b'I' => c.image_number = num()?,
                b'p' => c.placement_id = num()?,
                b'o' => c.zlib = ch()? == b'z',
                b'm' => c.more = num()? == 1,
                b'x' => {
                    c.src.0 = num()?;
                    c.raw_xy.0 = c.src.0;
                }
                b'y' => {
                    c.src.1 = num()?;
                    c.raw_xy.1 = c.src.1;
                }
                b'w' => c.src.2 = num()?,
                b'h' => c.src.3 = num()?,
                b'X' => c.offset.0 = num()?,
                b'Y' => c.offset.1 = num()?,
                b'c' => c.cols = num()?,
                b'r' => c.rows = num()?,
                b'C' => c.no_cursor_move = num()? == 1,
                b'U' => c.virtual_placement = num()? == 1,
                b'z' => {
                    c.z = std::str::from_utf8(value)
                        .ok()
                        .and_then(|s| s.parse().ok())
                        .ok_or("invalid z")?;
                }
                b'P' => c.parent.0 = num()?,
                b'Q' => c.parent.1 = num()?,
                b'd' => c.delete = ch()?,
                // S、O（文件读取的长度和偏移）这里用不到；其余未知的 key 忽略，给协议以后加 key 留余地。
                _ => {}
            }
        }
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_probe() {
        let c = Command::parse(b"i=31,s=1,v=1,a=q,t=d,f=24;AAAA").unwrap();
        assert_eq!(
            (c.action, c.image_id, c.width, c.height, c.medium, c.format),
            (b'q', 31, 1, 1, b'd', 24)
        );
        assert_eq!(c.payload, b"AAAA");
    }

    #[test]
    fn defaults_and_display_keys() {
        let c = Command::parse(b"").unwrap();
        assert_eq!(
            (c.action, c.format, c.medium, c.delete),
            (b't', 32, b'd', b'a')
        );
        let c =
            Command::parse(b"a=p,i=7,p=2,x=1,y=2,w=3,h=4,X=5,Y=6,c=10,r=3,C=1,z=-5,q=2").unwrap();
        assert_eq!(
            (c.src, c.offset, c.cols, c.rows, c.z, c.quiet),
            ((1, 2, 3, 4), (5, 6), 10, 3, -5, 2)
        );
        assert!(c.no_cursor_move);
    }

    #[test]
    fn malformed() {
        assert!(Command::parse(b"i=abc").is_err());
        assert!(Command::parse(b"a=tt").is_err());
        assert!(Command::parse(b"i").is_err());
        assert!(Command::parse(b"i=-1").is_err());
        assert_eq!(
            Command::parse(b"K=9,i=1").unwrap().image_id,
            1,
            "未知 key 忽略"
        );
    }
}
