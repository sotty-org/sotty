//! 把 [`ViewText`] 接到 kelp-platform 的视图扩展上（Services、无障碍）。`ViewText` 要搬进
//! kelp-appcore，trait 在 kelp-platform，两边都不在 kelp-app 里，所以套一层再实现。

use std::rc::Rc;

use kelp_appcore::view_text::ViewText;

pub struct Content(pub Rc<ViewText>);

impl kelp_platform::ViewContent for Content {
    fn visible_text(&self) -> String {
        self.0.visible()
    }

    fn selection_text(&self) -> Option<String> {
        self.0.selection()
    }

    fn has_selection(&self) -> bool {
        self.0.has_selection()
    }
}
