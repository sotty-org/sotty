//! 编进 iOS 量体积用：读 stdin 喂给 sotty-vt，导出状态，打印导出的字节数和历史行数。
//! `--no-default-features` 编出只有 std 的同一个程序，当基线。

use std::io::Read;

fn main() {
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input).unwrap();
    #[cfg(feature = "vt")]
    {
        use sotty_core::TerminalCore;
        let mut t = sotty_vt::Terminal::new(remote_replica::config(80, 24));
        t.advance(&input, std::time::Instant::now());
        let mut out = Vec::new();
        t.export_state(&mut out).unwrap();
        let again = sotty_vt::Terminal::import_state(&mut &out[..], remote_replica::config(80, 24))
            .unwrap();
        println!("{} {}", out.len(), again.history());
    }
    #[cfg(not(feature = "vt"))]
    println!("{}", input.len());
}
