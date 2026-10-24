//! L2 的判定（`docs/design/kelp-vt-memsoak.md` §4）：读 `examples/memsoak.rs` 写的 CSV，给结论。放在库里，
//! 测试拿伪造的 CSV 试判据（复查员 ac7 的 14 种，review70）。
//!
//! 只用压力正常的样本；内核账目第一次到 scrollback 上限（`--scrollback-mib`，要和跑的时候一样）的 95% 算
//! 灌满，不用账目自己的最大值，不然账目一直涨时灌满的时刻也跟着往后挪。之后看三样：
//! - 前后两半的峰值（`KERNEL_SLACK`、`FOOTPRINT_SLACK`）：抓后半段突然涨上去的；
//! - 内核账目开头和结尾的峰值（`KERNEL_END_SLACK`）：均匀上涨的泄漏，两半的峰值只差一半的涨幅，开头和
//!   结尾差将近全部；
//! - footprint 的回归斜率（`FOOTPRINT_TREND`）：footprint 被重排和 malloc 留着的内存搅得上下几十 MB，
//!   比两段的峰值抓不住 15% 的线性泄漏，斜率能。

/// 后半段的峰值最多比前半段的峰值大这么多。内核账目扣掉超链接表（锯齿形，一轮回收可能比半段还长，由
/// L1 按上限判）以后只有页里的内容在变，实测三轮都在 0.1% 以内，2% 足够；footprint 里有系统 malloc 留着
/// 没还的内存（重排、⌘K 以后几秒到一两分钟才还），实测 A 那一轮后半比前半高 5.6%，留到 10%。
pub const KERNEL_SLACK: f64 = 1.02;
pub const FOOTPRINT_SLACK: f64 = 1.10;

/// 内核账目扣掉超链接表，灌满后最后一段的峰值最多比开头一段的峰值大这么多。每段是灌满以后时长的
/// 1/10，至少 1 分钟。实测 A、B、C 三轮最多 +0.2%（⌘K、ED 3 以后账目掉下去再灌满，峰值还是那么高）；
/// 灌满后均匀涨 g 时这个比值约为 1 + 0.9g，门槛 1% 抓得到 1.2% 以上的线性泄漏（ac7 的 3% 测得 +2.8%）。
pub const KERNEL_END_SLACK: f64 = 1.01;
const END_WINDOW: f64 = 0.1;

/// footprint 在灌满 `WARMUP` 秒以后的回归斜率，乘上这段时长、除以均值，最多是这么多。灌满后头几分钟
/// malloc 留着的内存还在攒，A 那一轮从灌满起算斜率是 +12%，跳过 10 分钟后是 −7%；B、C 跳过以后是
/// −29%、−26%。门槛 5%：均匀涨 g 时这个值约为 0.75g（跳过的那段不算），抓得到 7% 以上的线性泄漏
/// （ac7 的 15% 测得 +11.6%）。跳过以后不到 10 分钟就不判这一项。
pub const FOOTPRINT_TREND: f64 = 0.05;
const WARMUP: f64 = 600.0;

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
    let mid = (full + end) / 2.0;
    let within = |from: f64, to: f64| -> Vec<&Row> {
        valid
            .iter()
            .copied()
            .filter(|r| r.t >= from && r.t < to)
            .collect()
    };
    let (first, second) = (within(full, mid), within(mid, f64::INFINITY));
    let peak = |rs: &[&Row], f: fn(&Row) -> f64| rs.iter().map(|r| f(r)).fold(0.0, f64::max);
    let median_extra = |rs: &[&Row]| {
        let mut d: Vec<f64> = rs.iter().map(|r| r.footprint - r.kernel).collect();
        d.sort_by(f64::total_cmp);
        d.get(d.len() / 2).copied().unwrap_or(0.0)
    };
    report.push(format!(
        "full after {:.1} min; halves {:.1}–{:.1} and {:.1}–{:.1} min ({} and {} valid samples)",
        full / 60.0,
        full / 60.0,
        mid / 60.0,
        mid / 60.0,
        end / 60.0,
        first.len(),
        second.len()
    ));
    let pages = |r: &Row| r.kernel - r.links;
    let (k1, k2) = (peak(&first, pages), peak(&second, pages));
    let (l1, l2) = (peak(&first, |r| r.links), peak(&second, |r| r.links));
    let (f1, f2) = (
        peak(&first, |r| r.footprint),
        peak(&second, |r| r.footprint),
    );
    report.push(format!(
        "kernel peak, without the hyperlink table  {k1:7.2} -> {k2:7.2} MB"
    ));
    report.push(format!(
        "hyperlink table peak (judged by L1)       {l1:7.2} -> {l2:7.2} MB"
    ));
    report.push(format!(
        "footprint peak                           {f1:7.1} -> {f2:7.1} MB"
    ));
    report.push(format!(
        "footprint - kernel, median                {:7.1} -> {:7.1} MB",
        median_extra(&first),
        median_extra(&second)
    ));
    // 开头和结尾：各取灌满以后时长的 1/10。
    let w = ((end - full) * END_WINDOW).max(60.0);
    let (head, tail) = (within(full, full + w), within(end - w, f64::INFINITY));
    let (e1, e2) = (peak(&head, pages), peak(&tail, pages));
    report.push(format!(
        "kernel peak, first and last {:.1} min      {e1:7.2} -> {e2:7.2} MB",
        w / 60.0
    ));
    // 跳过灌满后的 `WARMUP` 秒，剩下的做最小二乘。
    let warm = within(full + WARMUP, f64::INFINITY);
    let span = end - full - WARMUP;
    let trend = (span >= 600.0 && warm.len() >= 10).then(|| {
        let n = warm.len() as f64;
        let (mt, mf) = (
            warm.iter().map(|r| r.t).sum::<f64>() / n,
            warm.iter().map(|r| r.footprint).sum::<f64>() / n,
        );
        let sxy: f64 = warm.iter().map(|r| (r.t - mt) * (r.footprint - mf)).sum();
        let sxx: f64 = warm.iter().map(|r| (r.t - mt).powi(2)).sum();
        sxy / sxx * span / mf
    });
    match trend {
        Some(g) => report.push(format!(
            "footprint trend after {:.0} min warm-up    {:+7.1}% over {:.1} min",
            WARMUP / 60.0,
            g * 100.0,
            span / 60.0
        )),
        None => report.push(format!(
            "footprint trend: not judged, less than 10 min after the {:.0} min warm-up",
            WARMUP / 60.0
        )),
    }
    if lagging * 20 > rows.len() {
        return Verdict::Invalid("more than 5% of the samples are behind the pace".into());
    }
    if end - full < 600.0 {
        return Verdict::Invalid("less than 10 min after the scrollback filled up".into());
    }
    let mut fails = Vec::new();
    if k2 > k1 * KERNEL_SLACK {
        fails.push(format!(
            "kernel peak grew {:.1}% between the halves",
            (k2 / k1 - 1.0) * 100.0
        ));
    }
    if e2 > e1 * KERNEL_END_SLACK {
        fails.push(format!(
            "kernel peak grew {:.1}% from full to the end",
            (e2 / e1 - 1.0) * 100.0
        ));
    }
    if f2 > f1 * FOOTPRINT_SLACK {
        fails.push(format!(
            "footprint peak grew {:.1}% between the halves",
            (f2 / f1 - 1.0) * 100.0
        ));
    }
    if let Some(g) = trend.filter(|&g| g > FOOTPRINT_TREND) {
        fails.push(format!("footprint trend {:+.1}%", g * 100.0));
    }
    if fails.is_empty() {
        Verdict::Pass
    } else {
        Verdict::Fail(fails)
    }
}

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
        // 灌满后头 10 分钟 footprint 还在攒（malloc 留着的），之后平：不算泄漏（A 那一轮的形状）。
        let warmup = Fake {
            footprint: |m, f| f * (1.0 + 0.2 * ((m - 10.0) / 10.0).clamp(0.0, 1.0)),
            ..Fake::default()
        };
        assert_eq!(warmup.verdict(), Verdict::Pass);
    }

    /// 均匀上涨的泄漏：两半的峰值只差一半的涨幅，原来的判据要 footprint 涨到 22%、账目涨到 4% 才抓到。
    #[test]
    fn linear_leaks_fail() {
        for leak in [0.15, 0.22, 0.25] {
            let v = Fake {
                fp_leak: leak,
                ..Fake::default()
            }
            .verdict();
            assert!(fails(&v, "footprint trend"), "footprint +{leak}: {v}");
        }
        for leak in [0.03, 0.04, 0.05] {
            let v = Fake {
                k_leak: leak,
                ..Fake::default()
            }
            .verdict();
            assert!(fails(&v, "from full to the end"), "kernel +{leak}: {v}");
        }
        // 一直涨、很晚才过 95%（这里是第 41 分钟）：照样判。
        let forever = Fake {
            fill_min: 61.0,
            kern: 14.2,
            ..Fake::default()
        }
        .verdict();
        assert!(fails(&forever, "from full to the end"), "{forever}");
    }

    #[test]
    fn step_in_the_second_half_fails() {
        let v = Fake {
            pages: |m, p| if m >= 35.0 { p + 0.05 * 12.0 } else { p },
            ..Fake::default()
        }
        .verdict();
        assert!(fails(&v, "between the halves"), "{v}");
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
                "less than 10 min",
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
