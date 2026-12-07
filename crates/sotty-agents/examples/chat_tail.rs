//! 把一个会话记录按手机聊天视图的样子打出来：`cargo run -p sotty-agents --example chat_tail -- claude|codex <文件> [条数]`。
use sotty_agents::AgentKind;
use sotty_agents::transcript::{Entry, Tail};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let kind = if args[1] == "codex" {
        AgentKind::Codex
    } else {
        AgentKind::Claude
    };
    let last = args.get(3).and_then(|n| n.parse().ok()).unwrap_or(40);
    let (_, entries) = Tail::open(args[2].as_ref(), kind, last).expect("open");
    for entry in entries {
        let line = match entry {
            Entry::User(t) => format!("USER  {t}"),
            Entry::Agent(t) => format!("AGENT {t}"),
            Entry::Tool { name, detail } => format!("TOOL  {name}: {detail}"),
            Entry::Done => "DONE".into(),
        };
        println!(
            "{}",
            line.chars()
                .take(110)
                .collect::<String>()
                .replace('\n', " ⏎ ")
        );
    }
}
