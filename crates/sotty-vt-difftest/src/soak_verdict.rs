//! L2 的判定（`docs/design/sotty-vt-memsoak.md` §4）：读 `examples/memsoak.rs` 写的 CSV，给结论。放在库里，
//! 测试拿伪造的 CSV 试判据（复查员 ac7 的 14 种，review70；33 种，review71）。
//!
//! 只用压力正常的样本；scrollback 按上限记的账第一次到上限（`--scrollback-mib`，要和跑的时候一样）的 95%
//! 算灌满（CSV 没有 `accounted` 这一列的旧文件看内核账目：不压缩时两个差不多，压缩时内核账目只有压着的
//! 实际字节，到不了上限），不用账目自己的最大值，不然账目一直涨时灌满的时刻也跟着往后挪。灌满以后先跳过 `WARMUP`，剩下的
//! 至少要有 `MIN_SPAN`，不够就作废。之后看三样：
//! - 前后两半（`KERNEL_SLACK`、`FOOTPRINT_SLACK`）：抓后半段突然涨上去的；
//! - 内核账目开头和结尾的峰值（`KERNEL_END_SLACK`）：均匀上涨的泄漏，两半的峰值只差一半的涨幅，开头和
//!   结尾差得多；
//! - footprint 的回归斜率（`FOOTPRINT_TREND`）：只抓得到很大的泄漏，footprint 被重排和 malloc 留着的
//!   内存搅得上下几十 MB。
//!
//! 压缩的跑数（`memsoak --compress`，CSV 的 `repack_ms` 不空）：改列数以后历史整个常驻，压回去以前的样本
//! 不用，内核账目扣掉压着的字节（随内容浮动，不被上限卡住）；另判没压回去的样本变多（`DROPPED_SLACK`、
//! `DROPPED_GAIN`）和压回去变慢（`REPACK_SLACK`），不然压不回去的泄漏正好被筛掉；常驻的页过半判一直压不
//! 了；压着的字节两半的中位数（`PACKED_GAIN`）判压着的那部分在漏。内核那两项允许涨的字节按上限算：扣掉压着的以后只剩几页常驻，按它的比例判会被列数带着误判。

/// 灌满以后跳过这么多秒再判。内核账目过了 95% 还要再涨一段才到平台（页满了才开始修剪），按录制的速率
/// （C）是 3–5 分钟；不跳过时，C 截到 60 分钟、开头一段还在往上爬，判成 +20%（复查员 ac7）。footprint
/// 刚灌满时 malloc 留着的内存还在攒，A 那一轮攒了约 25 分钟；只跳过 10 分钟时，A 截到 30、45 分钟的
/// 斜率是 +31%、+19%。门槛按 A、B、C 定：每轮从灌满后 50 分钟起每隔 5 分钟截一次（共 15 次，都判
/// 通过），各项取最坏的，都不到门槛的一半。
const WARMUP: f64 = 1200.0;

/// 跳过 `WARMUP` 以后至少要有这么多秒，不够就作废：footprint 的斜率跨度越短越乱，20 分钟时 C 截断
/// 以后最多 +18%（Python 照同样的算法算的），30 分钟时 +12%。所以一轮要灌满以后 50 分钟：默认负载约
/// 35 分钟灌满，要跑 85 分钟以上。
const MIN_SPAN: f64 = 1800.0;

/// 后半段比前半段最多大这么多：内核账目比峰值，footprint 比 95 分位（不取最大值：单独一个翻倍的样本
/// 会判成 +100%，复查员 ac7）。内核账目扣掉超链接表（锯齿形，一轮回收可能比半段还长，由 L1 按上限判）
/// 以后只有页里的内容在变，截断最多 +0.08%，2% 足够。footprint 里有系统 malloc 留着没还的内存（重排、
/// ⌘K 以后几秒到一两分钟才还），截断最多 +12.5%（C），留到 25%。
pub const KERNEL_SLACK: f64 = 1.02;
pub const FOOTPRINT_SLACK: f64 = 1.25;

/// 内核账目扣掉超链接表，最后一段的峰值最多比开头一段的峰值大这么多。每段是判的时长（跳过 `WARMUP`
/// 以后）的 1/10，至少 1 分钟。截断最多 +0.33%（⌘K、ED 3 以后账目掉下去再灌满，峰值还是那么高）。
/// ac7 的伪造数据（60 分钟）：灌满后线性涨 3% 时是 +1.7%。
pub const KERNEL_END_SLACK: f64 = 1.01;
const END_WINDOW: f64 = 0.1;

/// 压缩的跑数（`memsoak --compress`）：后一半没压回去的样本的比例比前一半大到这么多倍、并且多了
/// `DROPPED_GAIN` 以上，判不通过（页解开以后压不回去）。只按倍数判时，正常的跑数（约 9% 的样本没压
/// 回去，每半段约 90 个样本）两半的个数各差几个就会超过 1.5 倍。
pub const DROPPED_SLACK: f64 = 1.5;
pub const DROPPED_GAIN: f64 = 0.15;

/// 压缩的跑数：改列数以后压回去要的时间，后一半的最大值最多是前一半的这么多倍，并且不超过
/// `REPACK_LIMIT_MS`。上限是空闲 250 ms 加上压满一遍的时间，留足余量；一直压不回去时 `repack_ms` 记的是
/// 已经过了多久（改列数的间隔那么长），靠这一条判出不通过，不是作废。
pub const REPACK_SLACK: f64 = 2.0;
pub const REPACK_LIMIT_MS: f64 = 30_000.0;

/// 压缩的跑数：压回去的样本里压着的字节，后一半的中位数比前一半最多多上限的这么多。压着的字节随内容和
/// 列数浮动（每分钟改一次列数时 4.6–6.5 MB），取中位数；真实跑数两半的中位数差 −0.22 MB（每分钟改列数）
/// 和 −0.03 MB（不改），上限 50 MiB 时门槛是 1.05 MB。判的时长 30 分钟时，两半的中位数隔 15 分钟，每分钟
/// 漏 0.07 MB 以上抓得到。
pub const PACKED_GAIN: f64 = 0.02;

/// footprint 在跳过 `WARMUP` 以后的回归斜率，乘上这段时长、除以均值，最多是这么多。截断以后在 −21.5%
/// 到 +12.3%（C）之间，门槛留到 30%。这一项只抓得到很大的泄漏：ac7 的伪造数据（60 分钟）线性涨 25%
/// 时才 +13.7%，和正常的 C 分不开。小的泄漏要靠内核账目那两项（`memory_stats` 和真实分配差不到 1%，
/// `tests/memsoak_accounting.rs`），内核以外的这里看不出来。
pub const FOOTPRINT_TREND: f64 = 0.30;

/// 结论，`code` 是 example 的退出码：0 通过，1 不通过，2 作废。
#[derive(Debug, PartialEq)]
pub enum Verdict {
    Pass,
    Fail(Vec<String>),
    Invalid(String),
}

impl Verdict {
    pub fn code(&self) -> i32 {
        match self {
            Verdict::Pass => 0,
            Verdict::Fail(_) => 1,
            Verdict::Invalid(_) => 2,
        }
    }
}

impl std::fmt::Display for Verdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Verdict::Pass => write!(f, "VERDICT pass"),
            Verdict::Fail(why) => write!(f, "VERDICT FAIL: {}", why.join(", ")),
            Verdict::Invalid(why) => write!(f, "VERDICT invalid: {why}"),
        }
    }
}

struct Row {
    t: f64,
    footprint: f64,
    kernel: f64,
    links: f64,
    /// scrollback 按上限记的账；旧的 CSV 没有这一列，是 NaN。
    accounted: f64,
    /// 页数、其中压着的页数和压着的字节（MB）；旧的 CSV 没有后两列，是 NaN。
    pages: f64,
    packed_pages: f64,
    packed: f64,
    /// 上次取样以后改列数以后压回去要的最长时间（毫秒），没改过是 0；不压缩的跑数和旧的 CSV 是 NaN。
    repack_ms: f64,
    pressure: i64,
    lag: bool,
}

/// 判定 `csv`（`examples/memsoak.rs` 写的格式）。`report` 收到各项的数字，一行一条。
pub fn analyze(csv: &str, scrollback_mib: usize, report: &mut Vec<String>) -> Verdict {
    let mut fed = 0.0;
    let rows: Vec<Row> = csv
        .lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let f: Vec<f64> = l
                .split(',')
                .map(|x| x.parse().unwrap_or(f64::NAN))
                .collect();
            let f = |i: usize| f.get(i).copied().unwrap_or(f64::NAN);
            fed = f(8);
            Row {
                t: f(0),
                footprint: f(1) / 1e6,
                kernel: f(2) / 1e6,
                links: f(5) / 1e6,
                accounted: f(11) / 1e6,
                pages: f(3),
                packed_pages: f(12),
                packed: f(13) / 1e6,
                repack_ms: f(14),
                pressure: f(7) as i64,
                lag: f(10) - f(9) > 10.0,
            }
        })
        .collect();
    let Some(last) = rows.last() else {
        return Verdict::Invalid("no samples".into());
    };
    let end = last.t;
    let valid: Vec<&Row> = rows.iter().filter(|r| r.pressure == 1).collect();
    let lagging = rows.iter().filter(|r| r.lag).count();
    report.push(format!(
        "{} samples, {} under memory pressure (dropped), {lagging} behind the pace, {:.0} B/s fed",
        rows.len(),
        rows.len() - valid.len(),
        fed / end.max(1.0)
    ));
    if valid.is_empty() {
        return Verdict::Invalid("no samples at normal memory pressure".into());
    }
    let limit = (scrollback_mib << 20) as f64 / 1e6;
    let filled = |r: &Row| {
        let held = if r.accounted.is_nan() {
            r.kernel
        } else {
            r.accounted
        };
        held >= 0.95 * limit
    };
    let Some(full) = valid.iter().find(|r| filled(r)).map(|r| r.t) else {
        return Verdict::Invalid(if rows.iter().any(filled) {
            format!("the scrollback filled up ({scrollback_mib} MiB) only under memory pressure")
        } else {
            format!("the scrollback never filled up ({scrollback_mib} MiB)")
        });
    };
    if lagging * 20 > rows.len() {
        return Verdict::Invalid("more than 5% of the samples are behind the pace".into());
    }
    let from = full + WARMUP;
    let judged: Vec<&Row> = valid.iter().copied().filter(|r| r.t >= from).collect();
    report.push(format!(
        "full after {:.1} min; judged from {:.1} min ({:.0} min warm-up) to {:.1} min, {} valid samples",
        full / 60.0,
        from / 60.0,
        WARMUP / 60.0,
        end / 60.0,
        judged.len()
    ));
    if end - from < MIN_SPAN {
        return Verdict::Invalid(format!(
            "less than {:.0} min after the scrollback filled up ({:.1} min after the first filled-up \
             sample at normal memory pressure)",
            (WARMUP + MIN_SPAN) / 60.0,
            (end - full) / 60.0
        ));
    }
    // 每 10 秒一个样本；压力不正常的丢掉了一半以上，剩下的不够判。
    let (Some(head_t), Some(tail_t)) = (judged.first().map(|r| r.t), judged.last().map(|r| r.t))
    else {
        return Verdict::Invalid(SPARSE.into());
    };
    if (judged.len() as f64) < (end - from) / 20.0 {
        return Verdict::Invalid(SPARSE.into());
    }
    let mid = (from + end) / 2.0;
    let mut fails = Vec::new();
    // 压缩的跑数：改列数以后历史整个是常驻的，压回去以前的样本内核账目是平时的好几倍，只用压回去以后的
    // 样本判下面各项；没压回去的样本变多、压回去变慢，各自判。
    let compressed = rows.iter().any(|r| !r.repack_ms.is_nan());
    let judged: Vec<&Row> = if compressed {
        // 压回去了：常驻的页（活动区和最新的一页）是整段里最少的那么多。刚写满一页、还没等到空闲去压的
        // 样本多一页常驻（约 0.5 MB），也不用。
        let resident = |r: &Row| r.pages - r.packed_pages;
        let fewest = judged
            .iter()
            .map(|r| resident(r))
            .fold(f64::INFINITY, f64::min);
        let settled = |r: &Row| resident(r) <= fewest;
        // 一直压不了：没有改列数的跑数（`--resize-every-min 0`）不记压回去的时间，上面的比例两半也一样，
        // 只能看常驻的页。压回去时常驻的是活动区和最新的一页（约 3 页），上限小到只有 5 页左右（约 3 MiB）
        // 时，压回去了也过半，会误判；memsoak 默认 50 MiB。
        let mut total: Vec<f64> = judged.iter().map(|r| r.pages).collect();
        total.sort_by(f64::total_cmp);
        let median = total[total.len() / 2];
        if fewest * 2.0 > median {
            fails.push(format!(
                "at least {fewest:.0} of {median:.0} pages stayed unpacked in every sample"
            ));
        }
        let halves = |keep: &dyn Fn(&Row) -> bool| {
            let (mut a, mut b) = (Vec::new(), Vec::new());
            for r in judged.iter().copied().filter(|r| keep(r)) {
                if r.t < mid { a.push(r) } else { b.push(r) }
            }
            (a, b)
        };
        let (a, b) = halves(&|_| true);
        let dropped =
            |rs: &[&Row]| rs.iter().filter(|r| !settled(r)).count() as f64 / rs.len().max(1) as f64;
        let (d1, d2) = (dropped(&a), dropped(&b));
        report.push(format!(
            "compressed run; samples not repacked yet {:5.1}% -> {:5.1}% (dropped below)",
            d1 * 100.0,
            d2 * 100.0
        ));
        if d2 > d1 * DROPPED_SLACK && d2 - d1 > DROPPED_GAIN {
            fails.push(format!(
                "samples not repacked yet went from {:.1}% to {:.1}% between the halves",
                d1 * 100.0,
                d2 * 100.0
            ));
        }
        let (r1, r2) = halves(&|r| r.repack_ms > 0.0);
        let repack = |rs: &[&Row]| {
            let mut v: Vec<f64> = rs.iter().map(|r| r.repack_ms).collect();
            v.sort_by(f64::total_cmp);
            (
                v.get(v.len() / 2).copied().unwrap_or(0.0),
                v.last().copied().unwrap_or(0.0),
            )
        };
        let ((p1, m1), (p2, m2)) = (repack(&r1), repack(&r2));
        report.push(format!(
            "repacked after a resize, p50 / max      {p1:5.0} / {m1:5.0} -> {p2:5.0} / {m2:5.0} ms \
             ({} and {} samples with a resize)",
            r1.len(),
            r2.len()
        ));
        if (!r1.is_empty() && m2 > m1 * REPACK_SLACK) || m2 > REPACK_LIMIT_MS {
            fails.push(format!(
                "repacking after a resize took up to {m2:.0} ms in the second half, {m1:.0} ms in the first"
            ));
        }
        // 压着的字节在漏：常驻的页和上面两项都看不出来。
        let (s1, s2) = halves(&settled);
        let median = |rs: &[&Row], f: fn(&Row) -> f64| {
            let mut v: Vec<f64> = rs.iter().map(|r| f(r)).collect();
            v.sort_by(f64::total_cmp);
            v.get(v.len() / 2).copied().unwrap_or(f64::NAN)
        };
        let (q1, q2) = (median(&s1, |r| r.packed), median(&s2, |r| r.packed));
        let ratio = |r: &Row| r.packed / r.accounted;
        report.push(format!(
            "packed bytes, median                     {q1:7.2} -> {q2:7.2} MB (of the accounted {:.3} -> {:.3})",
            median(&s1, ratio),
            median(&s2, ratio)
        ));
        if q2 - q1 > PACKED_GAIN * limit {
            fails.push(format!(
                "packed bytes grew {:.2} MB between the halves (median)",
                q2 - q1
            ));
        }
        if (s1.len() + s2.len()) * 2 < judged.len() {
            return if fails.is_empty() {
                Verdict::Invalid(
                    "more than half of the samples after the warm-up are not repacked yet".into(),
                )
            } else {
                Verdict::Fail(fails)
            };
        }
        judged.iter().copied().filter(|r| settled(r)).collect()
    } else {
        judged
    };
    let within = |from: f64, to: f64| -> Vec<&Row> {
        judged
            .iter()
            .copied()
            .filter(|r| r.t >= from && r.t < to)
            .collect()
    };
    let (first, second) = (within(from, mid), within(mid, f64::INFINITY));
    let peak = |rs: &[&Row], f: fn(&Row) -> f64| rs.iter().map(|r| f(r)).fold(0.0, f64::max);
    let quantile = |rs: &[&Row], q: f64, f: fn(&Row) -> f64| {
        let mut v: Vec<f64> = rs.iter().map(|r| f(r)).collect();
        v.sort_by(f64::total_cmp);
        v.get(((v.len() as f64 * q) as usize).min(v.len().saturating_sub(1)))
            .copied()
            .unwrap_or(0.0)
    };
    // 压着的字节随内容和列数浮动（满账时约 ±15%），不像常驻的页那样被上限卡住，单独打出来（上面的
    // packed / accounted），这里扣掉。
    let pages = |r: &Row| r.kernel - r.links - if r.packed.is_nan() { 0.0 } else { r.packed };
    let (k1, k2) = (peak(&first, pages), peak(&second, pages));
    // 下面两项允许涨的字节：按比例乘上基数。压缩的跑数扣掉压着的字节以后只剩几页常驻，这几页的大小随列数
    // 变（每分钟改一次列数的跑数里差 0.06 MB，约 4%），按它的比例判会误判；基数用上限，和不压的跑数一样
    // 涨这么多字节才算。
    let grew = |from: f64, to: f64, slack: f64| {
        to - from > (slack - 1.0) * if compressed { limit } else { from }
    };
    let (l1, l2) = (peak(&first, |r| r.links), peak(&second, |r| r.links));
    let fp95 = |rs: &[&Row]| quantile(rs, 0.95, |r| r.footprint);
    let (f1, f2) = (fp95(&first), fp95(&second));
    let extra = |rs: &[&Row]| quantile(rs, 0.5, |r| r.footprint - r.kernel);
    report.push(format!(
        "halves {:.1}–{:.1} and {:.1}–{:.1} min ({} and {} valid samples)",
        from / 60.0,
        mid / 60.0,
        mid / 60.0,
        end / 60.0,
        first.len(),
        second.len()
    ));
    report.push(format!(
        "kernel peak, without the hyperlink table  {k1:7.2} -> {k2:7.2} MB{}",
        if compressed {
            " (and packed pages)"
        } else {
            ""
        }
    ));
    report.push(format!(
        "hyperlink table peak (judged by L1)       {l1:7.2} -> {l2:7.2} MB"
    ));
    report.push(format!(
        "footprint 95th percentile                {f1:7.1} -> {f2:7.1} MB"
    ));
    report.push(format!(
        "footprint - kernel, median                {:7.1} -> {:7.1} MB",
        extra(&first),
        extra(&second)
    ));
    // 开头和结尾：各取判的时长的 1/10，从第一个和最后一个样本算起（中间缺样本时也有东西比）。
    let w = ((end - from) * END_WINDOW).max(60.0);
    let (head, tail) = (
        within(head_t, head_t + w),
        within(tail_t - w, f64::INFINITY),
    );
    let (e1, e2) = (peak(&head, pages), peak(&tail, pages));
    report.push(format!(
        "kernel peak, first and last {:.1} min      {e1:7.2} -> {e2:7.2} MB",
        w / 60.0
    ));
    let span = end - from;
    let n = judged.len() as f64;
    let (mt, mf) = (
        judged.iter().map(|r| r.t).sum::<f64>() / n,
        judged.iter().map(|r| r.footprint).sum::<f64>() / n,
    );
    let sxy: f64 = judged.iter().map(|r| (r.t - mt) * (r.footprint - mf)).sum();
    let sxx: f64 = judged.iter().map(|r| (r.t - mt).powi(2)).sum();
    let trend = sxy / sxx * span / mf;
    report.push(format!(
        "footprint trend                          {:+7.1}% over {:.1} min",
        trend * 100.0,
        span / 60.0
    ));
    if grew(k1, k2, KERNEL_SLACK) {
        fails.push(format!(
            "kernel peak grew {:.2} MB ({:.1}%) between the halves",
            k2 - k1,
            (k2 / k1 - 1.0) * 100.0
        ));
    }
    if grew(e1, e2, KERNEL_END_SLACK) {
        fails.push(format!(
            "kernel peak grew {:.2} MB ({:.1}%) from the start to the end",
            e2 - e1,
            (e2 / e1 - 1.0) * 100.0
        ));
    }
    if f2 > f1 * FOOTPRINT_SLACK {
        fails.push(format!(
            "footprint 95th percentile grew {:.1}% between the halves",
            (f2 / f1 - 1.0) * 100.0
        ));
    }
    if trend > FOOTPRINT_TREND {
        fails.push(format!("footprint trend {:+.1}%", trend * 100.0));
    }
    if fails.is_empty() {
        Verdict::Pass
    } else {
        Verdict::Fail(fails)
    }
}

const SPARSE: &str = "more than half of the samples after the warm-up are under memory pressure";

#[cfg(test)]
mod tests {
    use super::*;

    /// 伪造一轮：`minutes` 分钟，每 10 秒一个样本；前 `fill_min` 分钟线性灌到 `kern` MB（页）和 `fp` MB
    /// （footprint），之后页按 `k_leak`、footprint 按 `fp_leak` 线性涨（到结束时涨这么多）。照 ac7 的
    /// gen.py（review70）。
    struct Fake {
        minutes: f64,
        fill_min: f64,
        kern: f64,
        fp: f64,
        fp_leak: f64,
        k_leak: f64,
        links: fn(f64) -> f64,
        pressure: fn(f64) -> i64,
        lag: fn(f64) -> u64,
        /// 按分钟改页的值（在泄漏之后）。
        pages: fn(f64, f64) -> f64,
        footprint: fn(f64, f64) -> f64,
        /// 有的话 CSV 多一列 `accounted`：灌满以后是这么多 MB，灌的时候线性涨（`--compress` 时内核账目
        /// 只有压着的实际字节，比它小得多）。
        accounted: Option<f64>,
        /// 有的话是 `--compress` 的跑数，CSV 再多三列；要和 `accounted` 一起给。
        packed: Option<Packed>,
    }

    /// `--compress` 的跑数：页（`kern`、`pages`）都是压着的，另有 `resident` MB 常驻。
    #[derive(Clone, Copy)]
    struct Packed {
        /// 第 `i` 个样本（第 `m` 分钟）是不是还没压回去：内核账目是整份 `accounted` 加常驻的，压着的页是 0。
        unpacked: fn(f64, u64) -> bool,
        /// 每分钟改一次列数，压回去要多少毫秒。
        repack_ms: fn(f64) -> f64,
        resident: fn(f64) -> f64,
        /// 刚写满一页、还没压：多一页（0.5 MB）常驻。
        rollover: fn(f64, u64) -> bool,
    }

    impl Default for Packed {
        /// 约 9% 的样本没压回去（真实跑数是 9.4%），1 秒压回去，常驻 1 MB。
        fn default() -> Packed {
            Packed {
                unpacked: |_, i| i % 11 == 5,
                repack_ms: |_| 1000.0,
                resident: |_| 1.0,
                rollover: |_, _| false,
            }
        }
    }

    impl Default for Fake {
        fn default() -> Fake {
            Fake {
                minutes: 60.0,
                fill_min: 10.0,
                kern: 12.0,
                fp: 30.0,
                fp_leak: 0.0,
                k_leak: 0.0,
                links: |_| 0.5,
                pressure: |_| 1,
                lag: |_| 0,
                pages: |_, p| p,
                footprint: |_, f| f,
                accounted: None,
                packed: None,
            }
        }
    }

    impl Fake {
        fn csv(&self) -> String {
            let mut s = String::from(
                "t_s,footprint,kernel_total,pages,pool_pages,links,load1,pressure,fed_bytes,ticks_done,ticks_due",
            );
            s += match (self.accounted, self.packed) {
                (_, Some(_)) => ",accounted,packed_pages,packed,repack_ms\n",
                (Some(_), None) => ",accounted\n",
                (None, None) => "\n",
            };
            for i in 0..=(self.minutes * 6.0) as u64 {
                let t = i as f64 * 10.0;
                let m = t / 60.0;
                let (pg, f) = if m < self.fill_min {
                    (self.kern * m / self.fill_min, self.fp * m / self.fill_min)
                } else {
                    let frac = (m - self.fill_min) / (self.minutes - self.fill_min);
                    (
                        self.kern * (1.0 + self.k_leak * frac),
                        self.fp * (1.0 + self.fp_leak * frac),
                    )
                };
                let (pg, f) = ((self.pages)(m, pg), (self.footprint)(m, f));
                let l = (self.links)(m);
                let due = (t * 10.0) as u64;
                let acc = self.accounted.unwrap_or(0.0) * (m / self.fill_min).min(1.0);
                // 压缩的跑数：常驻的，压着的页数、字节；没压回去时压着的是 0、页全常驻。
                // 压缩的跑数：103 页，压回去时 3 页常驻。
                let packed = self.packed.map(|p| {
                    let r = (p.resident)(m);
                    if (p.unpacked)(m, i) {
                        (acc + r, 0, 0.0)
                    } else if (p.rollover)(m, i) {
                        (pg + r + 0.5, 99, pg)
                    } else {
                        (pg + r, 100, pg)
                    }
                });
                let kernel = packed.map_or(pg, |(k, _, _)| k);
                s += &format!(
                    "{t:.1},{},{},{},1,{},2.0,{},{},{},{due}",
                    (f * 1e6) as u64,
                    ((kernel + l) * 1e6) as u64,
                    if packed.is_some() { 103 } else { 10 },
                    (l * 1e6) as u64,
                    (self.pressure)(m),
                    (t * 30000.0) as u64,
                    due - (self.lag)(m),
                );
                if self.accounted.is_some() {
                    s += &format!(",{}", (acc * 1e6) as u64);
                }
                if let (Some(p), Some((_, n, bytes))) = (self.packed, packed) {
                    let ms = if i % 6 == 0 { (p.repack_ms)(m) } else { 0.0 };
                    s += &format!(",{n},{},{ms}", (bytes * 1e6) as u64);
                }
                s += "\n";
            }
            s
        }

        fn verdict(&self) -> Verdict {
            analyze(&self.csv(), 10, &mut Vec::new())
        }
    }

    fn fails(v: &Verdict, what: &str) -> bool {
        matches!(v, Verdict::Fail(why) if why.iter().any(|w| w.contains(what)))
    }

    #[test]
    fn flat_runs_pass() {
        assert_eq!(Fake::default().verdict(), Verdict::Pass);
        // 超链接表 7 分钟一轮的大锯齿：扣掉以后是平的。
        let saw = Fake {
            links: |m| 3.0 * ((m % 7.0) / 7.0),
            ..Fake::default()
        };
        assert_eq!(saw.verdict(), Verdict::Pass);
        // ⌘K 以后账目掉到三成，10 分钟里灌回去：峰值不变。
        let clear = Fake {
            pages: |m, p| {
                if (30.0..40.0).contains(&m) {
                    p * (0.3 + 0.07 * (m - 30.0))
                } else {
                    p
                }
            },
            ..Fake::default()
        };
        assert_eq!(clear.verdict(), Verdict::Pass);
        // 灌满后近 20 分钟 footprint 还在攒（malloc 留着的），之后平：不算泄漏（A 那一轮的形状）。
        let warmup = Fake {
            footprint: |m, f| f * (1.0 + 0.3 * ((m - 10.0) / 18.0).clamp(0.0, 1.0)),
            ..Fake::default()
        };
        assert_eq!(warmup.verdict(), Verdict::Pass);
        // 灌得慢，过了 95% 还要涨 6 分钟才到平台（C 那一轮的形状，ac7 的 N6）。
        let slow = Fake {
            minutes: 90.0,
            fill_min: 35.0,
            ..Fake::default()
        };
        assert_eq!(slow.verdict(), Verdict::Pass);
        // 刚灌满就有 6 分钟压力不正常（ac7 的 N4）。
        let gap = Fake {
            minutes: 70.0,
            pressure: |m| if (8.0..14.0).contains(&m) { 2 } else { 1 },
            ..Fake::default()
        };
        assert_eq!(gap.verdict(), Verdict::Pass);
        // 热身刚结束就缺 6 分钟：头一段从第一个判的样本算起，不是空的。
        let late_gap = Fake {
            pressure: |m| if (28.0..34.0).contains(&m) { 2 } else { 1 },
            ..Fake::default()
        };
        assert_eq!(late_gap.verdict(), Verdict::Pass);
        // 单独一个样本 footprint 翻倍、三倍（ac7 的 N7）：比 95 分位，不受影响。
        let spikes = Fake {
            footprint: |m, f| {
                if (m - 50.0).abs() < 1e-9 {
                    2.0 * f
                } else if (m - 60.0).abs() < 1e-9 {
                    3.0 * f
                } else {
                    f
                }
            },
            ..Fake::default()
        };
        assert_eq!(spikes.verdict(), Verdict::Pass);
    }

    /// `--compress`：内核账目只有压着的实际字节（这里 4 MB，到不了 10 MiB 的 95%），灌满看 `accounted`。
    /// `--compress`：改列数以后约 9% 的样本还没压回去，内核账目是平时的几倍；压着的字节随内容和列数
    /// 浮动约 ±15%。只用压回去的样本、扣掉压着的字节以后是平的。
    #[test]
    fn compressed_runs_judge_repacked_samples() {
        let run = Fake {
            kern: 4.0,
            accounted: Some(10.5),
            // 没压回去的样本是随机落的：真实跑数里头一段一个都没有，最后一段有（全部样本的头尾峰值是
            // 8.30 -> 53.96 MB）。
            // 刚写满一页的样本也一样（真实跑数里约 2%），这里只落在后面一段。
            packed: Some(Packed {
                unpacked: |m, i| m >= 33.0 && i % 11 == 5,
                rollover: |m, i| m >= 50.0 && i % 13 == 7,
                ..Packed::default()
            }),
            // 真实跑数里只用压回去的样本，两半的峰值是 8.30 -> 8.58 MB（+3.4%，上限的 0.5%）。这里压着的
            // 4 MB 涨 3.4% 是上限的 1.3%。
            pages: |m, p| p * if m >= 45.0 { 1.034 } else { 1.0 },
            ..Fake::default()
        };
        assert_eq!(run.verdict(), Verdict::Pass);
        // 每分钟改一次列数，压着的字节跟着上下 ±15%（真实跑数 4.6–6.5 MB）。
        let widths = Fake {
            kern: 4.0,
            accounted: Some(10.5),
            packed: Some(Packed::default()),
            pages: |m, p| p * (1.0 + 0.15 * (m * 1.7).sin()),
            ..Fake::default()
        };
        assert_eq!(widths.verdict(), Verdict::Pass);
        // 只在后一半有一分钟压得差（真实跑数里压着的字节最多差 1.9 MB，上限的 3.6%；这里 4 MB 的 10%
        // 是上限的 3.8%）：比中位数，不比最大值。
        let once = Fake {
            pages: |m, p| p * if (50.0..51.0).contains(&m) { 1.1 } else { 1.0 },
            ..widths
        };
        assert_eq!(once.verdict(), Verdict::Pass);
    }

    /// 压着的字节在漏：扣掉压着的以后内核账目是平的，常驻的页、压回去的时间都正常，只有压着的字节在涨。
    #[test]
    fn compressed_runs_with_a_packed_leak_fail() {
        // 灌满以后每分钟漏 0.2 MB（复查员的伪造数据）和 0.03 MB：50 分钟里压着的 4 MB 涨 10 MB、1.5 MB。
        for leak in [2.5, 0.375] {
            let v = Fake {
                kern: 4.0,
                accounted: Some(10.5),
                k_leak: leak,
                packed: Some(Packed::default()),
                ..Fake::default()
            }
            .verdict();
            assert!(fails(&v, "packed bytes grew"), "+{leak}: {v}");
            assert!(!fails(&v, "kernel peak"), "+{leak}: {v}");
        }
    }

    /// 页解开以后压不回去：只用压回去的样本的话正好被筛掉，要靠没压回去的样本变多、压回去变慢判出来。
    #[test]
    fn compressed_runs_that_stop_repacking_fail() {
        let compressed = |packed| Fake {
            kern: 4.0,
            accounted: Some(10.5),
            packed: Some(packed),
            ..Fake::default()
        };
        // 第 45 分钟以后一直压不回去。
        let stuck = compressed(Packed {
            unpacked: |m, i| m >= 45.0 || i % 11 == 5,
            ..Packed::default()
        });
        assert!(
            fails(&stuck.verdict(), "not repacked"),
            "{:?}",
            stuck.verdict()
        );
        // 压回去越来越慢，样本还没多起来。
        let slow = compressed(Packed {
            repack_ms: |m| if m >= 45.0 { 2500.0 } else { 1000.0 },
            ..Packed::default()
        });
        assert!(fails(&slow.verdict(), "repacking"), "{:?}", slow.verdict());
        // 正常的抖动：没压回去的样本两半差几个、压回去的时间差一点，不算。
        let noisy = compressed(Packed {
            unpacked: |m, i| i % if m >= 45.0 { 7 } else { 12 } == 5,
            repack_ms: |m| if m >= 45.0 { 1800.0 } else { 1000.0 },
            ..Packed::default()
        });
        assert_eq!(noisy.verdict(), Verdict::Pass);
        // 从头到尾一直压不回去：没有压回去的样本、没压回去的比例两半一样，靠压回去的时间判（每分钟改一次
        // 列数，记的是上一次改了以后过了多久）。
        let never = compressed(Packed {
            unpacked: |_, _| true,
            repack_ms: |_| 60_000.0,
            ..Packed::default()
        });
        assert!(
            fails(&never.verdict(), "repacking"),
            "{:?}",
            never.verdict()
        );
        // 压回去的时间正常、只是样本不够（大半没压回去）：作废。
        let sparse = compressed(Packed {
            unpacked: |_, i| i % 3 != 0,
            ..Packed::default()
        });
        assert!(
            matches!(sparse.verdict(), Verdict::Invalid(_)),
            "{:?}",
            sparse.verdict()
        );
        // 没有改列数（不记压回去的时间），也一直压不了。
        let unpacked = compressed(Packed {
            unpacked: |_, _| true,
            repack_ms: |_| 0.0,
            ..Packed::default()
        });
        assert!(
            fails(&unpacked.verdict(), "stayed unpacked"),
            "{:?}",
            unpacked.verdict()
        );
        // 常驻的部分在漏（扣掉压着的字节以后涨 0.5 MB，上限 10 MiB 的 2% 是 0.21 MB）。
        let leak = compressed(Packed {
            resident: |m| 1.0 + 0.5 * ((m - 10.0) / 50.0).max(0.0),
            ..Packed::default()
        });
        assert!(
            fails(&leak.verdict(), "kernel peak"),
            "{:?}",
            leak.verdict()
        );
    }

    /// 常驻的几页随列数变大变小：真实跑数里最后一段正好比开头一段宽，扣掉压着的字节以后的峰值是
    /// 1.58 -> 1.60 MB（+1.0%）。按上限算涨了 0.02 MB，不算。
    #[test]
    fn compressed_runs_allow_resident_pages_to_change_with_the_width() {
        let run = Fake {
            kern: 4.0,
            accounted: Some(10.5),
            packed: Some(Packed {
                resident: |m| if m >= 55.0 { 1.04 } else { 1.0 },
                ..Packed::default()
            }),
            ..Fake::default()
        };
        assert_eq!(run.verdict(), Verdict::Pass);
    }

    #[test]
    fn compressed_runs_fill_by_the_accounted_bytes() {
        let packed = Fake {
            kern: 4.0,
            accounted: Some(10.5),
            ..Fake::default()
        };
        assert_eq!(packed.verdict(), Verdict::Pass);
        let v = Fake {
            kern: 4.0,
            ..Fake::default()
        }
        .verdict();
        assert!(
            matches!(v, Verdict::Invalid(ref w) if w.contains("never filled")),
            "{v}"
        );
        let v = Fake {
            kern: 12.0,
            accounted: Some(9.0),
            ..Fake::default()
        }
        .verdict();
        assert!(
            matches!(v, Verdict::Invalid(ref w) if w.contains("never filled")),
            "有 accounted 这一列时不看内核账目：{v}"
        );
        // 泄漏照样看内核账目抓。
        let v = Fake {
            kern: 4.0,
            accounted: Some(10.5),
            k_leak: 0.05,
            ..Fake::default()
        }
        .verdict();
        assert!(matches!(v, Verdict::Fail(_)), "{v}");
    }

    /// 均匀上涨的泄漏：两半的峰值只差一半的涨幅，靠头尾和斜率抓。footprint 的门槛是按正常跑数的噪声定的，
    /// 60 分钟里要涨 70% 以上才抓得到；80% 时斜率是 +33%，斜率算小一半就抓不到了。
    #[test]
    fn linear_leaks_fail() {
        for leak in [0.8, 1.0] {
            let v = Fake {
                fp_leak: leak,
                ..Fake::default()
            }
            .verdict();
            assert!(fails(&v, "footprint trend"), "footprint +{leak}: {v}");
        }
        // 内核账目涨 3% 时头尾差 +1.7%。
        for leak in [0.03, 0.04, 0.05] {
            let v = Fake {
                k_leak: leak,
                ..Fake::default()
            }
            .verdict();
            assert!(
                fails(&v, "from the start to the end"),
                "kernel +{leak}: {v}"
            );
        }
        // 一直涨、很晚才过 95%（这里是第 67 分钟）：照样判。
        let forever = Fake {
            minutes: 120.0,
            fill_min: 121.0,
            kern: 18.0,
            ..Fake::default()
        }
        .verdict();
        assert!(fails(&forever, "from the start to the end"), "{forever}");
    }

    #[test]
    fn steps_in_the_second_half_fail() {
        let v = Fake {
            pages: |m, p| if m >= 50.0 { p + 0.05 * 12.0 } else { p },
            ..Fake::default()
        }
        .verdict();
        assert!(
            fails(&v, "kernel peak grew 0.60 MB (5.0%) between the halves"),
            "{v}"
        );
        let v = Fake {
            footprint: |m, f| if m >= 50.0 { f * 1.4 } else { f },
            ..Fake::default()
        }
        .verdict();
        assert!(fails(&v, "footprint 95th percentile grew 40.0%"), "{v}");
    }

    /// 两半从热身结束算起：第 38 分钟跳涨 3%，落在前半段里（判的是 28.3–60 分钟，分界在 44.2），只有头尾
    /// 那一项判得出；从灌满算起的话，分界在 34.2，两半那一项也会报。
    #[test]
    fn halves_start_after_the_warm_up() {
        let v = Fake {
            pages: |m, p| if m >= 38.0 { p * 1.03 } else { p },
            ..Fake::default()
        }
        .verdict();
        assert!(fails(&v, "from the start to the end"), "{v}");
        assert!(!fails(&v, "between the halves"), "{v}");
    }

    #[test]
    fn unusable_runs_are_invalid() {
        let cases = [
            (
                Fake {
                    pressure: |_| 2,
                    ..Fake::default()
                },
                "no samples at normal memory pressure",
            ),
            (
                Fake {
                    pressure: |m| if m < 30.0 { 2 } else { 1 },
                    pages: |m, p| if m < 30.0 { p } else { p * 0.5 },
                    ..Fake::default()
                },
                "only under memory pressure",
            ),
            (
                Fake {
                    kern: 8.0,
                    ..Fake::default()
                },
                "never filled up",
            ),
            (
                Fake {
                    lag: |m| if m > 30.0 { 50 } else { 0 },
                    ..Fake::default()
                },
                "behind the pace",
            ),
            (
                Fake {
                    minutes: 15.0,
                    ..Fake::default()
                },
                "less than 50 min",
            ),
            // 灌满以后 41.7 分钟：热身以后只剩 21.7 分钟，footprint 的斜率还判不了。
            (
                Fake {
                    minutes: 50.0,
                    ..Fake::default()
                },
                "less than 50 min",
            ),
            (
                Fake {
                    pressure: |m| if (30.0..55.0).contains(&m) { 2 } else { 1 },
                    ..Fake::default()
                },
                "more than half of the samples after the warm-up",
            ),
        ];
        for (fake, why) in cases {
            let v = fake.verdict();
            assert!(
                matches!(&v, Verdict::Invalid(w) if w.contains(why)),
                "{why}: {v}"
            );
        }
    }
}
