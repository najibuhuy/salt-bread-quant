//! Indicators over bars, each a value per bar and NaN until there are enough.
//! The averages start from the plain mean of their first period, as
//! TradingView's do.

use crate::market::Bar;

pub fn closes(bars: &[Bar]) -> Vec<f64> {
    bars.iter().map(|b| b.c).collect()
}

/// Smooths with weight `alpha` on the newest, seeded with the mean of the
/// first `n` numbers there are.
pub fn smooth(x: &[f64], n: usize, alpha: f64) -> Vec<f64> {
    let mut out = vec![f64::NAN; x.len()];
    let first = x.iter().position(|v| !v.is_nan()).unwrap_or(x.len());
    let seed = first + n - 1;
    if n == 0 || seed >= x.len() {
        return out;
    }
    out[seed] = x[first..=seed].iter().sum::<f64>() / n as f64;
    for i in seed + 1..x.len() {
        out[i] = out[i - 1] + alpha * (x[i] - out[i - 1]);
    }
    out
}

pub fn ema(x: &[f64], n: usize) -> Vec<f64> {
    smooth(x, n, 2.0 / (n as f64 + 1.0))
}

pub fn sma(x: &[f64], n: usize) -> Vec<f64> {
    let mut out = vec![f64::NAN; x.len()];
    if n > 0 {
        for (i, w) in x.windows(n).enumerate() {
            out[i + n - 1] = w.iter().sum::<f64>() / n as f64;
        }
    }
    out
}

/// Wilder's RSI.
pub fn rsi(x: &[f64], n: usize) -> Vec<f64> {
    let change = |f: fn(f64) -> f64| -> Vec<f64> {
        std::iter::once(f64::NAN).chain(x.windows(2).map(|w| f(w[1] - w[0]))).take(x.len()).collect()
    };
    let up = smooth(&change(|d| d.max(0.0)), n, 1.0 / n as f64);
    let down = smooth(&change(|d| (-d).max(0.0)), n, 1.0 / n as f64);
    up.iter()
        .zip(&down)
        .map(|(u, d)| match (u, d) {
            _ if u.is_nan() || d.is_nan() => f64::NAN,
            (_, 0.0) => 100.0,
            (0.0, _) => 0.0,
            _ => 100.0 - 100.0 / (1.0 + u / d),
        })
        .collect()
}

/// The MACD's histogram: its line less its signal.
pub fn macd_hist(x: &[f64], fast: usize, slow: usize, signal: usize) -> Vec<f64> {
    let line: Vec<f64> = ema(x, fast).iter().zip(ema(x, slow)).map(|(f, s)| f - s).collect();
    line.iter().zip(ema(&line, signal)).map(|(l, s)| l - s).collect()
}

/// Where the last close is in its Bollinger band: 0 at the lower, 1 at the
/// upper.
pub fn bollinger_position(x: &[f64], n: usize, width: f64) -> f64 {
    let Some(last) = x.len().checked_sub(n).and_then(|from| x.get(from..)).filter(|w| !w.is_empty()) else {
        return f64::NAN;
    };
    let mean = last.iter().sum::<f64>() / n as f64;
    let dev = (last.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n as f64).sqrt();
    if dev > 0.0 {
        (last[n - 1] - (mean - width * dev)) / (2.0 * width * dev)
    } else {
        f64::NAN
    }
}

/// A bar's volume over the mean of the `n` before it.
pub fn relative_volume(bars: &[Bar], i: usize, n: usize) -> f64 {
    if n == 0 || i < n || i >= bars.len() {
        return f64::NAN;
    }
    let mean = bars[i - n..i].iter().map(|b| b.v).sum::<f64>() / n as f64;
    if mean > 0.0 {
        bars[i].v / mean
    } else {
        f64::NAN
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn averages_by_hand() {
        let x = [2.0, 4.0, 6.0, 8.0, 12.0];
        let s = sma(&x, 3);
        assert!(s[1].is_nan() && near(s[2], 4.0) && near(s[4], 26.0 / 3.0));
        // Seed 4 at the third, then half way to each: 6, 9.
        let e = ema(&x, 3);
        assert!(e[1].is_nan() && near(e[2], 4.0) && near(e[3], 6.0) && near(e[4], 9.0));
        assert!(ema(&x, 9).iter().all(|v| v.is_nan()));
        assert!(sma(&[], 3).is_empty() && sma(&x, 0).iter().all(|v| v.is_nan()));
    }

    #[test]
    fn rsi_by_hand() {
        // Changes +2 −1 +3, period 3: ups 5/3, downs 1/3 → 100 − 100/6.
        let r = rsi(&[10.0, 12.0, 11.0, 14.0, 13.0], 3);
        assert!(r[2].is_nan() && near(r[3], 100.0 - 100.0 / 6.0));
        // Then −1: ups 10/9, downs (2/3 + 1)/3 = 5/9 → 100 − 100/3.
        assert!(near(r[4], 100.0 - 100.0 / 3.0));
        assert_eq!(rsi(&[1.0, 2.0, 3.0, 4.0], 3)[3], 100.0);
        assert_eq!(rsi(&[4.0, 3.0, 2.0, 1.0], 3)[3], 0.0);
    }

    #[test]
    fn rsi_of_a_known_series() {
        // StockCharts' worked example: 70.53, 66.32, 66.55 (its closes are
        // rounded, hence the tolerance).
        let x = [
            44.3389, 44.0902, 44.1497, 43.6124, 44.3278, 44.8264, 45.0955, 45.4245, 45.8433, 46.0826, 45.8931, 46.0328,
            45.6140, 46.2820, 46.2820, 46.0028, 46.0328,
        ];
        let r = rsi(&x, 14);
        assert!((r[14] - 70.53).abs() < 0.1 && (r[15] - 66.32).abs() < 0.1 && (r[16] - 66.55).abs() < 0.1, "{r:?}");
    }

    #[test]
    fn macd_by_hand() {
        // Averages of 2 and 3, signal 2, of 1 2 4 8: fast seeds at 1.5 then
        // 19/6, 115/18; slow at 7/3, 31/6. Line 5/6, 11/9; signal seeds at
        // 37/36, so the histogram is 7/36.
        let h = macd_hist(&[1.0, 2.0, 4.0, 8.0], 2, 3, 2);
        assert!(h[2].is_nan() && near(h[3], 7.0 / 36.0), "{h:?}");
    }

    #[test]
    fn bands_and_volume_by_hand() {
        // 1 to 5: mean 3, deviation √2; the last is √2 deviations up of ±2.
        let p = bollinger_position(&[1.0, 2.0, 3.0, 4.0, 5.0], 5, 2.0);
        assert!(near(p, 0.5 + 2f64.sqrt() / 4.0));
        assert!(bollinger_position(&[1.0, 1.0], 2, 2.0).is_nan() && bollinger_position(&[1.0], 2, 2.0).is_nan());
        let bars: Vec<Bar> = [10.0, 20.0, 30.0, 60.0].iter().map(|v| Bar { t: 1, o: 1.0, h: 1.0, l: 1.0, c: 1.0, v: *v }).collect();
        assert!(near(relative_volume(&bars, 3, 3), 3.0));
        assert!(relative_volume(&bars, 2, 3).is_nan());
    }
}
