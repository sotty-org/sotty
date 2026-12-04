//! "装了新版本"的状态（`docs/design/upgrade-handoff.md` §2.5.1）：磁盘上的包换成了别的构建时，
//! 角落里显示重启按钮（[`crate::chrome::Chrome::corner`]），tooltip 按这里的文案。

/// 磁盘上装着的包和正在跑的不是同一个构建。同一个构建时没有这个值。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateInfo {
    /// 新包的版本号（`CFBundleShortVersionString`），只用来显示。
    pub version: String,
    pub kind: UpdateKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateKind {
    /// 版本号一样，构建不同（开发期间每次安装都是这样）。
    NewBuild,
    /// 版本号也不同。
    NewVersion,
    /// 磁盘上的包没换，新版本下载好了：退出时换上。
    Downloaded,
}

impl UpdateInfo {
    /// 角落里重启按钮的 tooltip，无障碍的 help 也用它。
    pub fn tooltip(&self) -> String {
        match self.kind {
            UpdateKind::NewVersion => {
                format!("Sotty {} is installed. Restart to use it.", self.version)
            }
            UpdateKind::NewBuild => "A new build of Sotty is installed. Restart to use it.".into(),
            UpdateKind::Downloaded => {
                format!("Sotty {} is ready. Restart to update.", self.version)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tooltip_names_the_version_only_when_it_changed() {
        let info = |kind| UpdateInfo {
            version: "1.2".into(),
            kind,
        };
        assert_eq!(
            info(UpdateKind::NewVersion).tooltip(),
            "Sotty 1.2 is installed. Restart to use it."
        );
        assert_eq!(
            info(UpdateKind::NewBuild).tooltip(),
            "A new build of Sotty is installed. Restart to use it."
        );
        assert_eq!(
            info(UpdateKind::Downloaded).tooltip(),
            "Sotty 1.2 is ready. Restart to update."
        );
    }
}
