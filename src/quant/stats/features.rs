//! What a learner is shown of a bar, what it is to foretell, and how rows are
//! split so that no answer leaks into its lessons.

use super::super::math::*;
use super::data::Bar;
use super::util::*;
use std::ops::Range;

/// Bars before the first row that has every feature.
pub const WARM: usize = 50;

pub const NAMES: [&str; 15] = [
    "Return of the bar", "Return over 5 bars", "Return over 10 bars", "Return over 20 bars", "Volatility over 20 bars",
    "Volatility of 5 bars against 20", "Relative strength (14)", "MACD less its signal", "Distance from the 10-bar average",
    "Distance from the 20-bar average", "Distance from the 50-bar average", "Range of the bar", "Place of the close in the range",
    "Gap at the open", "Volume against its 20-bar average",
];

/// Relative strength (Wilder, 1978), 0 to 1; NaN for the first `n` bars.
pub fn rsi(c: &[f64], n: usize) -> Vec<f64> {
    let (mut up, mut down) = (0.0, 0.0);
    let mut out = vec![f64::NAN; c.len()];
    for i in 1..c.len() {
        let d = c[i] - c[i - 1];
        // A plain mean to begin with, then Wilder's slow one.
        let keep = if i <= n { 1.0 } else { (n as f64 - 1.0) / n as f64 };
        let share = 1.0 / n as f64;
        up = up * keep + d.max(0.0) * share;
        down = down * keep + (-d).max(0.0) * share;
        if i >= n {
            out[i] = if up + down > 0.0 { up / (up + down) } else { 0.5 };
        }
    }
    out
}

fn ema(x: &[f64], n: usize) -> Vec<f64> {
    let k = 2.0 / (n as f64 + 1.0);
    let mut e = x.first().copied().unwrap_or(0.0);
    x.iter().map(|v| { e += k * (v - e); e }).collect()
}

/// A row for each bar from `WARM` on, made of that bar and those before it.
pub fn features(b: &[Bar]) -> Vec<Vec<f64>> {
    let c: Vec<f64> = b.iter().map(|b| b.c).collect();
    let l: Vec<f64> = c.iter().map(|v| v.ln()).collect();
    let r: Vec<f64> = (0..l.len()).map(|i| if i == 0 { 0.0 } else { l[i] - l[i - 1] }).collect();
    let strength = rsi(&c, 14);
    let macd: Vec<f64> = ema(&c, 12).iter().zip(ema(&c, 26)).map(|(a, b)| a - b).collect();
    let signal = ema(&macd, 9);
    (WARM..b.len())
        .map(|i| {
            let spread = |n: usize| stdev(&r[i + 1 - n..=i]);
            let average = |n: usize| (c[i] / mean(&c[i + 1 - n..=i])).ln();
            let (slow, fast) = (spread(20), spread(5));
            let volume = b[i - 19..=i].iter().map(|b| b.v).sum::<f64>() / 20.0;
            let out = vec![
                r[i], l[i] - l[i - 5], l[i] - l[i - 10], l[i] - l[i - 20],
                slow, if slow > 0.0 { fast / slow } else { 1.0 },
                strength[i], (macd[i] - signal[i]) / c[i],
                average(10), average(20), average(50),
                (b[i].h / b[i].l).ln(),
                if b[i].h > b[i].l { (b[i].c - b[i].l) / (b[i].h - b[i].l) } else { 0.5 },
                (b[i].o / c[i - 1]).ln(),
                if volume > 0.0 { b[i].v / volume } else { 1.0 },
            ];
            debug_assert_eq!(out.len(), NAMES.len());
            out
        })
        .collect()
}

/// What came of a bar, and the bar at which that was known.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Label {
    pub y: f64,
    pub end: usize,
    /// 1 top first, −1 bottom first, 0 time ran out.
    pub hit: i8,
}

/// Log return over the next `ahead` bars; `None` where they haven't been yet.
pub fn forward(b: &[Bar], ahead: usize) -> Vec<Option<Label>> {
    (0..b.len()).map(|i| b.get(i + ahead).map(|e| Label { y: (e.c / b[i].c).ln(), end: i + ahead, hit: 0 })).collect()
}

/// Triple barrier (Lopez de Prado, "Advances in financial machine learning",
/// 2018, chapter 3): 1 if the price first rises `up` times the spread expected
/// over `ahead` bars, 0 if it first falls `down` times that, and when time runs
/// out whichever way it then stands. The spread is that of the last 20 returns.
/// A bar that reaches both is counted as a fall, for nobody knows the order.
pub fn triple_barrier(b: &[Bar], ahead: usize, up: f64, down: f64) -> Vec<Option<Label>> {
    (0..b.len())
        .map(|i| {
            if i < 20 || i + ahead >= b.len() {
                return None;
            }
            let r: Vec<f64> = (i - 19..=i).map(|k| (b[k].c / b[k - 1].c).ln()).collect();
            let wide = stdev(&r) * (ahead as f64).sqrt();
            let (top, low) = (b[i].c * (up * wide).exp(), b[i].c * (-down * wide).exp());
            if wide > 0.0 {
                for (k, bar) in b.iter().enumerate().take(i + ahead + 1).skip(i + 1) {
                    if bar.l <= low {
                        return Some(Label { y: 0.0, end: k, hit: -1 });
                    }
                    if bar.h >= top {
                        return Some(Label { y: 1.0, end: k, hit: 1 });
                    }
                }
            }
            Some(Label { y: f64::from(b[i + ahead].c > b[i].c), end: i + ahead, hit: 0 })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Split {
    pub train: Vec<usize>,
    pub test: Range<usize>,
}

/// Rows to learn from and rows to be judged on, for each fold. `at` is the bar
/// of each row and `end` the bar at which its answer was known.
///
/// Going forward, only rows whose answer was known `embargo` bars before the
/// first test row are learnt from. Purged folds (Lopez de Prado, chapter 7)
/// learn from later rows too, but drop those whose answer overlaps a test
/// answer and the `embargo` bars after it.
pub fn splits(at: &[usize], end: &[usize], folds: usize, embargo: usize, forward: bool) -> Vec<Split> {
    let n = at.len();
    let first = if forward { n * 2 / 5 } else { 0 };
    (0..folds)
        .filter_map(|k| {
            let test = first + (n - first) * k / folds..first + (n - first) * (k + 1) / folds;
            if test.is_empty() {
                return None;
            }
            let last = end[test.clone()].iter().copied().max()?;
            let train: Vec<usize> = (0..n)
                .filter(|&i| {
                    let before = end[i] + if forward { embargo } else { 0 } < at[test.start];
                    before || (!forward && at[i] > last + embargo)
                })
                .collect();
            Some(Split { train, test })
        })
        .collect()
}

/// Mean and spread of each column over the rows given, and nothing else.
#[derive(Debug, Clone, PartialEq)]
pub struct Scaler {
    pub mean: Vec<f64>,
    pub sd: Vec<f64>,
}

impl Scaler {
    pub fn fit(rows: &[Vec<f64>], from: &[usize]) -> Self {
        let (mean, sd) = (0..rows.first().map_or(0, Vec::len))
            .map(|j| {
                let c: Vec<f64> = from.iter().map(|&i| rows[i][j]).collect();
                (mean(&c), autocov(&c, 0).sqrt())
            })
            .unzip();
        Self { mean, sd }
    }

    /// A column that stood still in the lessons says nothing: 0. Far-off values
    /// are held at ten spreads, or one wild bar would rule a linear model.
    pub fn apply(&self, row: &[f64]) -> Vec<f64> {
        row.iter()
            .enumerate()
            .map(|(j, v)| if self.sd[j] > 1e-12 * self.mean[j].abs() { ((v - self.mean[j]) / self.sd[j]).clamp(-10.0, 10.0) } else { 0.0 })
            .collect()
    }
}

#[cfg(test)]
pub mod tests {
    use super::super::util::check::*;
    use super::*;

    /// Made-up bars with gaps, ranges and volume.
    pub fn bars(seed: u64, n: usize) -> Vec<Bar> {
        let mut r = Rng::new(seed);
        let mut p = 100.0_f64;
        (0..n)
            .map(|i| {
                let o = p * (0.003 * r.normal()).exp();
                let c = o * (0.01 * r.normal()).exp();
                let (h, l) = (o.max(c) * (0.004 * r.normal().abs()).exp(), o.min(c) * (-0.004 * r.normal().abs()).exp());
                p = c;
                Bar { t: i as f64 * 864e5, o, h, l, c, v: 1e6 * (0.3 * r.normal()).exp() }
            })
            .collect()
    }

    /// The same up to `keep`, a different world after it.
    fn otherwise(b: &[Bar], keep: usize) -> Vec<Bar> {
        let mut out = b.to_vec();
        for (i, b) in out.iter_mut().enumerate().skip(keep) {
            let k = 3.0 + (i % 7) as f64;
            *b = Bar { t: b.t, o: b.o * k, h: b.h * k * 1.5, l: b.l * k * 0.5, c: b.c * k * 1.1, v: b.v * 40.0 };
        }
        out
    }

    #[test]
    fn features_know_only_the_past() {
        let b = bars(1, 200);
        for keep in [WARM + 1, 120, 199] {
            let (x, y) = (features(&b), features(&otherwise(&b, keep)));
            assert_eq!(x[..keep - WARM], y[..keep - WARM]);
            assert_ne!(x[keep - WARM], y[keep - WARM]);
            // Nor do they depend on how many bars there are.
            assert_eq!(x[..keep - WARM], features(&b[..keep])[..]);
        }
    }

    #[test]
    fn answers_are_fixed_once_known() {
        let b = bars(2, 200);
        let other = otherwise(&b, 130);
        for (x, y) in [(forward(&b, 5), forward(&other, 5)), (triple_barrier(&b, 10, 1.0, 1.0), triple_barrier(&other, 10, 1.0, 1.0))] {
            for i in 0..200 {
                if let Some(l) = x[i].filter(|l| l.end < 130) {
                    assert_eq!(Some(l), y[i]);
                }
            }
            assert!(x[199].is_none() && x.iter().flatten().all(|l| l.end < 200));
        }
    }

    #[test]
    fn barriers_by_hand() {
        // Returns of ±1% in turn, then 5 bars: the spread is about 1.03%, over 4
        // bars about 2.05%, so the bars stand near 102.07 and 97.97.
        let flat = |c: f64| Bar { t: f64::NAN, o: c, h: c, l: c, c, v: 0.0 };
        let mut b: Vec<Bar> = (0..21).map(|i| flat(if i % 2 == 0 { 100.0 } else { 100.0 * 0.01f64.exp() })).collect();
        let tail = |v: [(f64, f64, f64); 4]| v.map(|(h, l, c)| Bar { t: f64::NAN, o: c, h, l, c, v: 0.0 });
        let ask = |b: &mut Vec<Bar>, v| { b.truncate(21); b.extend(tail(v)); triple_barrier(b, 4, 1.0, 1.0)[20].unwrap() };
        assert_eq!(ask(&mut b, [(101., 99., 100.), (103., 100., 101.), (100., 90., 95.), (95., 95., 95.)]), Label { y: 1.0, end: 22, hit: 1 });
        assert_eq!(ask(&mut b, [(101., 99., 100.), (101., 97., 98.), (110., 98., 105.), (105., 105., 105.)]), Label { y: 0.0, end: 22, hit: -1 });
        // Both in one bar: a fall.
        assert_eq!(ask(&mut b, [(103., 97., 100.), (100., 100., 100.), (100., 100., 100.), (100., 100., 100.)]).hit, -1);
        assert_eq!(ask(&mut b, [(101., 99., 100.), (101., 99., 100.), (101., 99., 100.), (101., 99., 100.5)]), Label { y: 1.0, end: 24, hit: 0 });
    }

    #[test]
    fn no_lesson_overlaps_its_exam() {
        let b = bars(3, 400);
        let labels = triple_barrier(&b, 12, 1.5, 1.0);
        let at: Vec<usize> = (WARM..400).filter(|&i| labels[i].is_some()).collect();
        let end: Vec<usize> = at.iter().map(|&i| labels[i].unwrap().end).collect();
        for (forward, embargo) in [(true, 0), (true, 5), (false, 0), (false, 8)] {
            let all = splits(&at, &end, 5, embargo, forward);
            assert_eq!(all.len(), 5);
            assert_eq!(all[4].test.end, at.len());
            for s in &all {
                assert!(s.train.len() > 100);
                for &i in &s.train {
                    // Bars i..=end[i] must not touch those of any test row.
                    assert!(s.test.clone().all(|j| end[i] < at[j] || at[i] > end[j]));
                    assert!(!forward || end[i] + embargo < at[s.test.start]);
                    assert!(end[i] < at[s.test.start] || at[i] > end[s.test.clone()].iter().max().unwrap() + embargo);
                }
            }
        }
    }

    #[test]
    fn the_scaler_sees_only_its_rows() {
        let mut x = features(&bars(4, 200));
        let from: Vec<usize> = (0..90).collect();
        let a = Scaler::fit(&x, &from);
        x[90..].iter_mut().flatten().for_each(|v| *v = 1e6);
        assert_eq!(a, Scaler::fit(&x, &from));
        let z: Vec<Vec<f64>> = x[..90].iter().map(|r| a.apply(r)).collect();
        near(z.iter().map(|r| r[6]).sum::<f64>(), 0.0, 1e-9);
        near(z.iter().map(|r| r[6].powi(2)).sum::<f64>() / 90.0, 1.0, 1e-9);
    }

    #[test]
    fn strength_by_hand() {
        // Up 2, up 1, down 3 over three bars: 3 of 6 points were gains; then up
        // 2: gains (1·2 + 2)/3 = 4/3, losses 1·2/3.
        let r = rsi(&[10.0, 12.0, 13.0, 10.0, 12.0], 3);
        near(r[3], 0.5, 1e-12);
        near(r[4], (4.0 / 3.0) / (4.0 / 3.0 + 2.0 / 3.0), 1e-12);
    }
}
