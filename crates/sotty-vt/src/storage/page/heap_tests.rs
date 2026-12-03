//! 样式表和旁表的账和分配器对得上：用计数分配器量表实际占的堆内存，和 `capacity_bytes`（`memory_stats`
//! 用）、`bytes`（scrollback 上限用）比。记账公式写小了（例如漏了控制字节）这里能抓到；两边用同一个公式的
//! 检查（`PageList::check`）抓不到。

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell as StdCell;

use sotty_core::Color;

use super::super::{Style, Wide};
use super::*;

/// 按线程数堆上活着的字节，测试之间互不干扰。
struct Counting;

thread_local! {
    static LIVE: StdCell<isize> = const { StdCell::new(0) };
}

fn add(n: isize) {
    let _ = LIVE.try_with(|l| l.set(l.get() + n));
}

// SAFETY: 都转给 System，只多记一个线程局部的数。
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        add(layout.size() as isize);
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        add(layout.size() as isize);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        add(-(layout.size() as isize));
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        add(new_size as isize - layout.size() as isize);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// 页的样式表和旁表实际占的堆内存：换成空表时还给分配器的字节（空表不分配）。
fn table_heap(p: &mut Page) -> usize {
    let before = LIVE.with(StdCell::get);
    p.styles = StyleTable::new();
    p.side = Side::default();
    (before - LIVE.with(StdCell::get)) as usize
}

/// 3 行 80 列：登记 `styles` 种样式；每行前 `marks` 格带组合字符（每 5 格一个国旗那样放在堆上的长
/// grapheme）、前 `links` 格挂超链接。
fn fill(p: &mut Page, styles: usize, marks: usize, links: usize) {
    for i in 0..styles {
        p.intern_style(&Style {
            fg: Color::indexed(i as u8),
            bg: Color::indexed((i / 256) as u8),
            ..Style::default()
        });
    }
    let flag = "\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}";
    for _ in 0..3 {
        let y = p.push_blank_row();
        let mut r = p.row_mut(y);
        for x in 0..marks {
            r.set(x, Cell::new('e', Wide::Narrow, 0));
            if x % 5 == 0 {
                flag.chars().for_each(|c| assert!(r.append_grapheme(x, c)));
            } else {
                r.append_grapheme(x, '\u{301}');
            }
        }
        for x in 0..links {
            r.set(x, Cell::new('l', Wide::Narrow, 0));
            r.set_link(x, x as u32 + 1);
        }
    }
}

/// 新页、从 pool 拿回来的页（表留着上次的容量）、写过又覆盖掉一部分的页：`capacity_bytes` 的表部分等于
/// 实际占的堆内存；`settle` 以后实际占用不超过 `bytes` 记的账，账和页是新的还是复用的无关。样式不到 4 种
/// 的新页，样式 Vec 第一次长就是 4 项，`settle` 不缩它（缩了要重新分配，下次复用又要长回去）。没有样式、
/// grapheme 和超链接的页，表的账是 0。
#[test]
fn table_accounting_matches_the_allocator() {
    let cases = [
        (0, 0, 0),
        (1, 1, 1),
        (3, 7, 2),
        (14, 15, 30),
        (100, 80, 80),
        (300, 80, 0),
    ];
    for (styles, marks, links) in cases {
        let mut fresh = Page::new(80, 3, 1);
        fill(&mut fresh, styles, marks, links);
        let mut reused = Page::new(80, 3, 2);
        fill(&mut reused, 4000, 80, 80);
        reused.reset(3);
        fill(&mut reused, styles, marks, links);
        // 覆盖掉后一半带组合字符和链接的格子，表里删掉的项留下墓碑。
        let mut overwritten = Page::new(80, 3, 4);
        fill(&mut overwritten, styles, marks, links);
        for y in 0..3 {
            let mut r = overwritten.row_mut(y);
            for x in marks.max(links) / 2..marks.max(links) {
                r.set(x, Cell::new('o', Wide::Narrow, 0));
            }
        }
        let what = format!("{styles} styles, {marks} marks, {links} links");
        let empty = (styles, marks, links) == (0, 0, 0);
        let account = fresh.bytes();
        assert_eq!(reused.bytes(), account, "{what}");
        for (name, mut p) in [
            ("fresh", fresh),
            ("reused", reused),
            ("overwritten", overwritten),
        ] {
            let what = format!("{name}, {what}");
            let grown = p.capacity_bytes()[2];
            let account = p.settle() - p.capacity_bytes()[0];
            if name == "fresh" && styles < 4 {
                assert_eq!(p.capacity_bytes()[2], grown, "{what}");
            }
            if empty {
                assert_eq!(account, 0, "{what}");
            }
            let [_, side, styles] = p.capacity_bytes();
            let heap = table_heap(&mut p);
            assert_eq!(side + styles, heap, "{what}");
            assert!(account >= heap, "{what}: 记账 {account}，实际 {heap}");
        }
    }
}
