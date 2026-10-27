//! 小而快的哈希（FxHash 的思路：乘一个奇数常量再旋转），只用于页内的样式表和 grapheme 表。
//! 键都是内核自己产生的，不需要抗碰撞攻击。

use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default, Clone, Copy)]
pub(crate) struct FxHasher(u64);

const K: u64 = 0xf135_7aea_2e62_a9c5;

impl Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut buf = [0u8; 8];
            buf[..chunk.len()].copy_from_slice(chunk);
            self.write_u64(u64::from_le_bytes(buf));
        }
    }

    #[inline]
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(K);
    }

    #[inline]
    fn write_u32(&mut self, v: u32) {
        self.write_u64(v as u64);
    }

    #[inline]
    fn write_u16(&mut self, v: u16) {
        self.write_u64(v as u64);
    }

    #[inline]
    fn write_u8(&mut self, v: u8) {
        self.write_u64(v as u64);
    }

    #[inline]
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }

    #[inline]
    fn finish(&self) -> u64 {
        // 高位混得更好，挪到低位给 hashbrown 用。
        self.0.rotate_left(26)
    }
}

pub(crate) type FxBuild = BuildHasherDefault<FxHasher>;
pub(crate) type FxHashMap<K, V> = std::collections::HashMap<K, V, FxBuild>;

/// hashbrown 一次比较的控制字节组宽：x86 有 SSE2 时 16，其他平台按机器字（arm64 实测 8，复查员 ac7）。
/// 控制字节比桶数多一组，给表尾的探测用。
const GROUP_WIDTH: usize = if cfg!(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_feature = "sse2"
)) {
    16
} else {
    size_of::<usize>()
};

/// std `HashMap` 实际占的字节（给 `Terminal::memory_stats` 用）：桶数乘每项的大小，加上每桶一个、另外
/// 一组（`GROUP_WIDTH`）控制字节。【按 std 里 hashbrown 的实现】`capacity()` 只有桶数的 7/8（桶数少于 8
/// 时是桶数减 1），删过项以后还会变小：删出来的墓碑占着位置，桶不还。所以按它的 8/7 向上取到 2 的幂，
/// 只要墓碑没吃掉一半以上都算得对；会大量删项的表（超链接表）要自己重建，见 `Links::retain`。
pub(crate) fn table_bytes<K, V, S>(m: &std::collections::HashMap<K, V, S>) -> usize {
    bucket_bytes::<K, V>(match m.capacity() {
        0 => 0,
        cap => (cap * 8).div_ceil(7).next_power_of_two(),
    })
}

/// 装得下 `items` 项的最小的表占的字节。【按 std 里 hashbrown 的实现】桶数：少于 4 项 4 桶，少于 8 项
/// 8 桶，少于 15 项 16 桶，再多是 8/7 倍取到 2 的幂。`shrink_to(items)` 以后表不比它大。
pub(crate) fn table_bytes_for<K, V>(items: usize) -> usize {
    bucket_bytes::<K, V>(match items {
        0 => 0,
        1..4 => 4,
        4..8 => 8,
        8..15 => 16,
        n => (n * 8 / 7).next_power_of_two(),
    })
}

fn bucket_bytes<K, V>(buckets: usize) -> usize {
    match buckets {
        0 => 0,
        b => b * (size_of::<(K, V)>() + 1) + GROUP_WIDTH,
    }
}
