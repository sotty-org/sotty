//! L2 的判定（`docs/design/kelp-vt-memsoak.md` §4）：读 `examples/memsoak.rs` 写的 CSV，给结论。放在库里，
//! 测试拿伪造的 CSV 试判据（复查员 ac7 的 14 种，review70；33 种，review71）。
//!
//! 只用压力正常的样本；内核账目第一次到 scrollback 上限（`--scrollback-mib`，要和跑的时候一样）的 95% 算
//! 灌满，不用账目自己的最大值，不然账目一直涨时灌满的时刻也跟着往后挪。灌满以后先跳过 `WARMUP`，剩下的
//! 至少要有 `MIN_SPAN`，不够就作废。之后看三样：
//! - 前后两半（`KERNEL_SLACK`、`FOOTPRINT_SLACK`）：抓后半段突然涨上去的；
//! - 内核账目开头和结尾的峰值（`KERNEL_END_SLACK`）：均匀上涨的泄漏，两半的峰值只差一半的涨幅，开头和
//!   结尾差得多；
//! - footprint 的回归斜率（`FOOTPRINT_TREND`）：只抓得到很大的泄漏，footprint 被重排和 malloc 留着的
//!   内存搅得上下几十 MB。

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
    let filled = |r: &Row| r.kernel >= 0.95 * limit;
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
    let pages = |r: &Row| r.kernel - r.links;
    let (k1, k2) = (peak(&first, pages), peak(&second, pages));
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
        "kernel peak, without the hyperlink table  {k1:7.2} -> {k2:7.2} MB"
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
    let mut fails = Vec::new();
    if k2 > k1 * KERNEL_SLACK {
        fails.push(format!(
            "kernel peak grew {:.1}% between the halves",
            (k2 / k1 - 1.0) * 100.0
        ));
    }
    if e2 > e1 * KERNEL_END_SLACK {
        fails.push(format!(
            "kernel peak grew {:.1}% from the start to the end",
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
            }
        }
    }

    impl Fake {
        fn csv(&self) -> String {
            let mut s = String::from(
                "t_s,footprint,kernel_total,pages,pool_pages,links,load1,pressure,fed_bytes,ticks_done,ticks_due\n",
            );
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
                s += &format!(
                    "{t:.1},{},{},10,1,{},2.0,{},{},{},{due}\n",
                    (f * 1e6) as u64,
                    ((pg + l) * 1e6) as u64,
                    (l * 1e6) as u64,
                    (self.pressure)(m),
                    (t * 30000.0) as u64,
                    due - (self.lag)(m),
                );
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
        assert!(fails(&v, "kernel peak grew 5.0% between the halves"), "{v}");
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
