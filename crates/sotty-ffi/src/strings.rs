//! Rust 分配、交给 Swift 的字符串（`include/sotty.h` 的 `sotty_string_free`）。
//!
//! debug 构建里记着交出去、还没收回的（地址，长度）：`sotty_string_free` 收到别的（Swift 分配
//! 的、释放过的、长度改过的）当场发现；Swift 把 Rust 的字符串当作剪贴板内容交回来、要 Rust 用
//! `host.free_string` 释放时也能发现。release 构建不记。

use std::collections::HashSet;
use std::sync::Mutex;

use crate::abi::SottyString;

static OUT: Mutex<Option<HashSet<(usize, usize)>>> = Mutex::new(None);

fn out<R>(f: impl FnOnce(&mut HashSet<(usize, usize)>) -> R) -> R {
    let mut out = OUT.lock().unwrap_or_else(|e| e.into_inner());
    f(out.get_or_insert_with(HashSet::new))
}

/// 交给 Swift。空的给 `{NULL, 0}`，不分配。
pub fn give(bytes: Vec<u8>) -> SottyString {
    if bytes.is_empty() {
        return SottyString::NULL;
    }
    let raw = Box::into_raw(bytes.into_boxed_slice());
    let s = SottyString {
        ptr: raw.cast::<u8>(),
        len: raw.len(),
    };
    if cfg!(debug_assertions) {
        out(|out| out.insert((s.ptr as usize, s.len)));
    }
    s
}

/// 收回 [`give`] 交出去的。`{NULL, 0}` 什么也不做。debug 构建里不是交出去、还没收回的返回
/// false，不释放。
///
/// # Safety
///
/// `s` 是 [`give`] 的返回值，没有改过、没有收回过。debug 构建会检查这一点，release 构建不查。
pub unsafe fn take_back(s: SottyString) -> bool {
    if s.ptr.is_null() {
        return true;
    }
    if cfg!(debug_assertions) && !out(|out| out.remove(&(s.ptr as usize, s.len))) {
        return false;
    }
    let raw = std::ptr::slice_from_raw_parts_mut(s.ptr.cast_mut(), s.len);
    // SAFETY: 调用方保证 ptr 和 len 来自 give 里的 Box::into_raw，只收回一次。
    drop(unsafe { Box::from_raw(raw) });
    true
}

/// `s` 是不是 Rust 交出去、还没收回的。release 构建总是 false。
pub fn is_ours(s: SottyString) -> bool {
    cfg!(debug_assertions) && !s.ptr.is_null() && out(|out| out.contains(&(s.ptr as usize, s.len)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_given_string_comes_back_once() {
        let s = give(b"abc".to_vec());
        assert!(is_ours(s));
        // SAFETY: 刚交出去的。
        assert_eq!(unsafe { std::slice::from_raw_parts(s.ptr, s.len) }, b"abc");
        assert!(unsafe { take_back(s) });
        assert!(!is_ours(s));
    }

    #[test]
    fn empty_is_null_and_null_is_free() {
        let s = give(Vec::new());
        assert!(s.ptr.is_null());
        assert_eq!(s.len, 0);
        // SAFETY: NULL 什么也不做。
        assert!(unsafe { take_back(SottyString::NULL) });
    }

    /// 释放过的、长度改过的、不是 Rust 分配的：debug 构建认出来，不释放。
    #[test]
    #[cfg(debug_assertions)]
    fn strings_that_are_not_ours_are_refused() {
        let s = give(b"abcd".to_vec());
        let shorter = SottyString { len: 3, ..s };
        // SAFETY: 认不出来时不碰内存。
        assert!(!unsafe { take_back(shorter) });
        let theirs = b"xyz";
        assert!(!unsafe { take_back(SottyString::borrow(theirs)) });
        assert!(unsafe { take_back(s) });
        assert!(!unsafe { take_back(s) }, "a second free");
    }
}
