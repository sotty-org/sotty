use super::*;

#[test]
fn close_needs_press_and_release_on_the_same_close_button() {
    let mut ids = TabIds::default();
    let (a, b) = (ids.alloc(), ids.alloc());
    assert_eq!(close_on_release(Some(a), Some(a)), Some(a));
    // 双击：第二次按下前 tab 已经少了一个，松开落在别的 tab 的 × 上。
    assert_eq!(close_on_release(Some(a), Some(b)), None);
    // 拖出去再松开、或者根本没在 × 上按下。
    assert_eq!(close_on_release(Some(a), None), None);
    assert_eq!(close_on_release(None, Some(b)), None);

    // 按下和松开之间 a 前面的 tab 被关掉了：下标变了，但 TabId 还认得出是同一个 tab。
    let mut tabs = TabList::default();
    let (first, second) = (ids.alloc(), ids.alloc());
    tabs.open(first);
    tabs.open(second);
    let pressed = tabs.get(1);
    assert_eq!(pressed, Some(second));
    tabs.close(first);
    assert_eq!(close_on_release(pressed, tabs.get(0)), Some(second));
}
