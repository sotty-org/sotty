//! 测试用的小工具。

use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

/// GPU 测试的期限：正常几秒内画完，留足机器负载很高时的余量。
pub const GPU_DEADLINE: Duration = Duration::from_secs(120);

/// 在单独的线程里跑 `body`，最多等 `limit`：超时就让测试失败，而不是一直挂着。离屏渲染
/// 读回像素时等 GPU 没有超时（`device.poll(Wait)`），负载很高时可能一直不返回，CPU 是 0。
/// 卡住的线程留在后台，测试进程结束时一起退出。`body` 里的 panic 照原样传出来。
///
/// `label` 写进超时消息（比如后端名），一眼看出是哪个卡住了。
pub fn with_deadline<T: Send + 'static>(
    label: &str,
    limit: Duration,
    body: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (tx, rx) = mpsc::channel();
    // 线程名就是 label：卡住时在 sample、lldb 里一眼能认出是哪个。
    let handle = std::thread::Builder::new()
        .name(label.to_owned())
        .spawn(move || {
            let _ = tx.send(body());
        })
        .expect("spawn the test thread");
    match rx.recv_timeout(limit) {
        Ok(value) => value,
        Err(RecvTimeoutError::Disconnected) => match handle.join() {
            Err(panic) => std::panic::resume_unwind(panic),
            Ok(()) => unreachable!("the body sends before returning"),
        },
        Err(RecvTimeoutError::Timeout) => panic!("{label}: did not finish within {limit:?}"),
    }
}

/// panic 的内容（`panic!` 的消息），给汇总失败用。
pub fn panic_message(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
        .unwrap_or_else(|| "panicked".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returns_the_value_or_fails_instead_of_hanging() {
        assert_eq!(with_deadline("value", Duration::from_secs(5), || 42), 42);
        let hang = std::panic::catch_unwind(|| {
            with_deadline("hang", Duration::from_millis(100), || {
                std::thread::sleep(Duration::from_secs(60));
            })
        });
        let message = panic_message(&*hang.expect_err("a body that never finishes fails the test"));
        assert!(message.starts_with("hang: did not finish"), "{message}");
        let inner = std::panic::catch_unwind(|| {
            with_deadline("boom", Duration::from_secs(5), || panic!("boom"));
        });
        assert!(inner.is_err(), "panics inside the body propagate");
    }
}

/// HIG 的 title-style（菜单项、按钮、标题、tab 栏上的短标签，见 AGENTS.md）。不对时返回原因。
///
/// 规则（HIG Menus、Writing）：
/// - 每个词首字母大写；第一个和最后一个词总是大写；
/// - 冠词、并列连词、四个字母以内的介词小写（[`MINOR`]）；
/// - 既能当介词又能当副词的词（[`EITHER`]），作短语动词的一部分时大写（"Set Up"、"Log In"、
///   "Scroll Up One Page"），作介词时小写（"Move Tabs to the Top"），这里两种都接受；
/// - 以小写字母开头的专名（[`LOWERCASE_NAMES`]，比如 macOS）照原样写，写成别的大小写算错；
/// - 带连字符的词每段分开检查（"Pre-Installed"）；首尾规则只管标题的第一段和最后一段（"Up-to-Date"）；
/// - 词两边的标点不算（"(zsh)"）；
/// - 数字（"Select Tab 1"）不管；末尾的 "…" 和 "?" 不算词的一部分。
pub fn title_style(title: &str) -> Result<(), String> {
    if title.ends_with('!') {
        return Err(format!("{title:?} ends with an exclamation mark"));
    }
    let mut words = Vec::new();
    for word in title.trim_end_matches(['…', '?']).split(' ') {
        if word.is_empty() {
            return Err(format!("{title:?} has a stray space"));
        }
        // 词两边的标点不算（"(zsh)"、"Tabs,"）；只有标点的词整个不算，最后一个词按剩下的算
        let word = word.trim_matches(|c: char| !c.is_alphanumeric());
        if !word.is_empty() {
            words.push(word);
        }
    }
    let last = words.len().saturating_sub(1);
    for (i, &word) in words.iter().enumerate() {
        if let Some(name) = LOWERCASE_NAMES
            .iter()
            .find(|name| name.eq_ignore_ascii_case(word))
        {
            if name != &word {
                return Err(format!("{title:?}: write {word:?} as {name:?}"));
            }
            continue;
        }
        let parts: Vec<&str> = word.split('-').collect();
        for (j, part) in parts.iter().enumerate() {
            let Some(first) = part.chars().next() else {
                return Err(format!("{title:?}: {word:?} has an empty part"));
            };
            if !first.is_alphabetic() {
                continue;
            }
            // 首尾规则只管整个标题的第一段和最后一段："Up-to-Date" 里的 "to" 照常小写
            let edge = (i == 0 && j == 0) || (i == last && j == parts.len() - 1);
            let lower = part.to_lowercase();
            let ok = if edge {
                first.is_uppercase()
            } else if MINOR.contains(&lower.as_str()) {
                first.is_lowercase()
            } else if EITHER.contains(&lower.as_str()) {
                true
            } else {
                first.is_uppercase()
            };
            if !ok {
                return Err(format!("{title:?}: {part:?} has the wrong case"));
            }
        }
    }
    Ok(())
}

/// 不在开头结尾时小写：冠词、并列连词、只能当介词的短介词（四个字母以内）。HIG 把 "from"、
/// "with"、"into"、"onto"、"upon" 也算在小写的介词里。
const MINOR: &[&str] = &[
    "a", "an", "the", "and", "but", "or", "nor", "for", "so", "yet", "as", "at", "by", "of", "to",
    "via", "per", "from", "with", "into", "onto", "upon",
];

/// 既能当介词又能当副词：作短语动词的一部分时大写，作介词时小写，两种都接受。
const EITHER: &[&str] = &["in", "on", "up", "down", "out", "off", "over"];

/// 以小写字母开头的专名，照原样写。
const LOWERCASE_NAMES: &[&str] = &["macOS", "iCloud", "iPhone", "iTerm2", "zsh", "bash", "fish"];

#[test]
fn title_style_follows_the_hig_rules() {
    for ok in [
        "New Tab",
        "Close Tabs to the Right",
        "Move Tabs to the Top",
        "Rename Tab…",
        "Select Tab 1",
        "Scroll Up One Page",
        "Clear to Start",
        "Bring All to Front",
        "Paste",
        "Import from iTerm2",
        "Open in macOS",
        "Share to iPhone…",
        "Log In",
        "Sign in with Passkey",
        "Built-In Themes",
        "Built-in Display",
        "Scroll to Top",
        "Up-to-Date",
        "Keep Up-to-Date",
        "Use the Login Shell (zsh)",
    ] {
        assert_eq!(title_style(ok), Ok(()), "{ok}");
    }
    for bad in [
        "New tab",
        "Close Tabs To The Right",
        "Scroll up one page",
        "Done!",
        // 最后一个词总是大写，小词也一样
        "Something to",
        "Import From iTerm2",
        "Copy With Formatting",
        "Pre-installed Themes",
        "Macos Settings",
        "Share to Iphone",
        "Up-To-Date",
        "Use the Login Shell (Zsh)",
        // 空格多了，或者最后一个词后面只剩标点，都不能让最后一个词躲过检查
        "Something to ",
        " New Tab",
        "New  Tab",
        "Something to –",
        "Something to (…)",
    ] {
        assert!(title_style(bad).is_err(), "{bad}");
    }
    assert_eq!(title_style("Something To"), Ok(()));
}
