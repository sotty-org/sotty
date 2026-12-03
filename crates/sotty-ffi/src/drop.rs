//! 拖放（`include/sotty.h` 的 `sotty_window_drop_files`）：C 的路径数组拷成 `PathBuf`。

use std::ffi::{OsStr, c_char};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use log::debug;

/// 一次最多收这么多个文件，多了整批不收。
pub const MAX_FILES: usize = 1024;

/// 单个路径最多这么多字节（不含 \0）。macOS 的 PATH_MAX 含结尾的 \0。
const MAX_PATH: usize = libc::PATH_MAX as usize - 1;

/// 拷走 `paths` 里的 `count` 个路径。不是 UTF-8 的照收：粘贴时转义（appcore 的
/// `paste::escape_paths`）。有一个是 NULL、空串、超过 PATH_MAX，或者超过 [`MAX_FILES`] 个时
/// 整批不收，返回 None：少粘一个参数，后面接 rm、mv 时看不出来。只记个数，不记路径。
///
/// # Safety
///
/// `paths` 是 NULL，或者指着 `count` 个指针，每个是 NULL 或者以 \0 结尾的字符串，调用期间
/// 有效。
pub unsafe fn paths(paths: *const *const c_char, count: usize) -> Option<Vec<PathBuf>> {
    if paths.is_null() || count == 0 {
        return None;
    }
    if count > MAX_FILES {
        debug!("dropped {count} files, more than {MAX_FILES}; none pasted");
        return None;
    }
    // SAFETY: 调用方保证 paths 指着 count 个指针。
    let raw = unsafe { std::slice::from_raw_parts(paths, count) };
    let mut out = Vec::with_capacity(count);
    for &p in raw {
        if p.is_null() {
            break;
        }
        // 最多看 MAX_PATH + 1 个字节找 \0：太长的不用整串扫完。
        // SAFETY: 调用方保证 p 以 \0 结尾；strnlen 不越过 \0。
        let len = unsafe { libc::strnlen(p, MAX_PATH + 1) };
        if len == 0 || len > MAX_PATH {
            break;
        }
        // SAFETY: 前 len 个字节都在 \0 之前。
        let bytes = unsafe { std::slice::from_raw_parts(p.cast::<u8>(), len) };
        out.push(PathBuf::from(OsStr::from_bytes(bytes)));
    }
    if out.len() < count {
        debug!(
            "dropped path {} of {count} is NULL, empty or too long; none pasted",
            out.len() + 1
        );
        return None;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;

    use super::*;

    fn take(items: &[Option<&[u8]>], count: usize) -> Option<Vec<PathBuf>> {
        let owned: Vec<Option<CString>> = items
            .iter()
            .map(|i| i.map(|b| CString::new(b).unwrap()))
            .collect();
        let ptrs: Vec<*const c_char> = owned
            .iter()
            .map(|o| o.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()))
            .collect();
        // SAFETY: ptrs 有 count 个（测试保证），字符串活到调用结束。
        unsafe { paths(ptrs.as_ptr(), count) }
    }

    #[test]
    fn one_bad_path_drops_the_batch() {
        let long = vec![b'a'; MAX_PATH + 1];
        let fits = [b"/".as_slice(), &vec![b'a'; MAX_PATH - 1]].concat();
        let good: [Option<&[u8]>; 3] = [Some(b"/tmp/a b"), Some(&fits), Some(b"/tmp/\xff")];
        let got = take(&good, 3).unwrap();
        assert_eq!(got[0], PathBuf::from("/tmp/a b"));
        assert_eq!(got[1].as_os_str().len(), MAX_PATH);
        assert_eq!(got[2].as_os_str().as_bytes(), b"/tmp/\xff");
        for bad in [None, Some(b"".as_slice()), Some(&long)] {
            let items = [good[0], bad, good[1]];
            assert_eq!(take(&items, 3), None, "{bad:?}");
        }
        // SAFETY: NULL 数组什么也不读。
        assert_eq!(unsafe { paths(std::ptr::null(), 3) }, None);
        assert_eq!(take(&good, 0), None);
    }

    #[test]
    fn more_than_max_files_drops_the_batch() {
        let items = vec![Some(b"/tmp/f".as_slice()); MAX_FILES + 1];
        assert_eq!(take(&items, MAX_FILES).map(|v| v.len()), Some(MAX_FILES));
        assert_eq!(take(&items, items.len()), None);
    }
}
